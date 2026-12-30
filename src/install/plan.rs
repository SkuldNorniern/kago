use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use super::need::Need;
use super::operation::{Digest, Operation, Program};
use super::{Resolved, Scope};
use crate::diagnostic::{self, Diagnostic, Diagnostics};
use crate::explorer_menu;
use crate::manifest::{
    Check, Detect, Downgrade, Edit, ExplorerMenu, Field, File, InputPage, Manifest, Place,
    ResourceScope, ScopeChoice, SemanticPath, SetupLook, Value,
};
use crate::package::{Os, PackageId, Target, Version};

/// where a file source like `build:app.exe` or `themes` is on disk.
pub trait Sources {
    /// # Errors
    ///
    /// when the source cannot be found or prepared, like a failed fetch.
    fn locate(&self, reference: &str) -> Result<PathBuf, String>;
}

/// plain paths relative to a directory.
impl Sources for Path {
    fn locate(&self, reference: &str) -> Result<PathBuf, String> {
        Ok(self.join(reference))
    }
}

/// everything one install does, in order. same manifest, target, scope,
/// components and payload give the same plan.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InstallPlan {
    /// settings an update leaves as they are, whose secret was not given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untouched: Vec<(Place, Edit)>,
    pub package: PackageId,
    pub name: String,
    pub version: Version,
    pub publisher: Option<String>,
    pub target: Target,
    pub scope: Scope,
    /// the person installing picks between everyone and just themselves;
    /// `scope` is where the pick starts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scope_open: bool,
    pub components: Vec<String>,
    /// whether this may replace a newer installed version.
    pub downgrade: Downgrade,
    pub operations: Vec<Operation>,
    /// optional components still open to the person installing, with the
    /// operations each brings. empty once [`InstallPlan::select`] ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
    /// ids of the optional components there were to pick, still known
    /// after [`InstallPlan::select`], so a receipt can tell a component
    /// left out from one that is new.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offered: Vec<String>,
    /// how the setup looked, so the uninstaller looks the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<Look>,
    /// other vendors' installers to run first, when missing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prerequisites: Vec<Prerequisite>,
    /// URL of the update feed, kept in the receipt for `kago update`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    /// `{app}` somewhere other than the platform's default, chosen at
    /// install. upgrades keep the folder of the install they replace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<PathBuf>,
    /// what the machine must have before anything changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<Need>,
    /// the package's own setup pages and their fields.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<InputPage>,
    /// folders of the app's own data, removed when uninstall is asked to
    /// remove the person's data too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub purge: Vec<String>,
    /// what was filled in, by field id, once [`InstallPlan::answered`]
    /// put the answers into the operations.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub answers: BTreeMap<String, String>,
}

/// the look of the setup and of the uninstaller it leaves.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Look {
    pub setup: SetupLook,
    /// the brand's main color, as RGB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<[u8; 3]>,
    /// the brand's small text at the bottom left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// another vendor's installer the install runs first when its check
/// fails. inside a setup the installer is the asset
/// [`Prerequisite::asset`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Prerequisite {
    pub id: String,
    pub name: String,
    /// build-side installer; empty inside a setup.
    #[serde(default, skip_serializing_if = "is_empty_path")]
    pub source: PathBuf,
    /// what to call it when it runs: some installers read their own name.
    pub file_name: String,
    pub arguments: Vec<String>,
    pub check: Check,
    /// its installer needs administrator rights.
    pub admin: bool,
}

impl Prerequisite {
    /// the setup asset holding its installer.
    #[must_use]
    pub fn asset(&self) -> String {
        format!("prerequisite:{}", self.id)
    }
}

fn is_empty_path(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

/// an optional component the setup can offer as a tick box.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// ticked unless the person unticks it.
    pub default: bool,
    /// always installed; shown ticked and locked.
    #[serde(default)]
    pub required: bool,
    pub depends: Vec<String>,
    /// indexes into `operations` that only this component brings.
    pub operations: Vec<usize>,
    /// bytes its files take once installed.
    #[serde(default)]
    pub size: u64,
    /// what it is for, when the setup should look for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detect: Option<Detect>,
}

impl InstallPlan {
    /// turns a resolution into concrete steps. reads the payload under
    /// the payload through `sources` to expand directories and hash files.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn build<S: Sources + ?Sized>(
        manifest: &Manifest,
        resolved: &Resolved,
        target: Target,
        scope: Scope,
        sources: &S,
    ) -> (Option<Self>, Diagnostics) {
        let mut diagnostics = Diagnostics::default();
        let mut files = Vec::new();
        for f in &resolved.files {
            if let Err(d) = payload(f, sources, &mut files) {
                diagnostics.push(d);
            }
        }
        files.sort_by(|a, b| a.target.cmp(&b.target));
        twice(files.iter().map(|f| &f.target), target, &mut diagnostics);
        windows_names(files.iter().map(|f| &f.target), target, &mut diagnostics);

        let mut directories = BTreeSet::new();
        for f in &files {
            let mut dir = f.target.parent();
            while !dir.relative().is_empty() && directories.insert(dir.clone()) {
                dir = dir.parent();
            }
        }

        let mut steps = Steps::default();
        for path in directories {
            steps.push(Operation::CreateDirectory { path }, None);
        }
        for f in files {
            let op = Operation::InstallFile {
                source: f.source,
                target: f.target,
                size: f.size,
                sha256: f.sha256,
                ownership: f.ownership,
            };
            steps.push(op, f.component);
        }
        // the main app's installed .ico, when it has one.
        let icon = manifest.application.entrypoint.as_ref().and_then(|id| {
            let icon_id = format!("{id}-icon");
            resolved
                .files
                .iter()
                .find(|f| f.logical_id.as_deref() == Some(icon_id.as_str()))
                .map(|f| f.target.clone())
        });
        let scope_open = manifest.install.scope == ScopeChoice::Choose;
        if scope_open {
            fixed_with_open_scope(resolved, &mut diagnostics);
        }
        steps.resources(resolved, scope, icon.as_ref(), manifest, &mut diagnostics);
        steps.firewall(manifest, resolved, scope, scope_open, &mut diagnostics);
        steps.drivers(resolved, scope, scope_open, &mut diagnostics);
        steps.explorer_menu(manifest, resolved, target, &mut diagnostics);
        steps.changes(resolved, scope, scope_open, &mut diagnostics);
        let entrypoint = manifest.application.entrypoint.as_ref().and_then(|id| {
            resolved
                .files
                .iter()
                .find(|f| f.logical_id.as_ref() == Some(id))
                .map(|f| f.target.clone())
        });
        let register = Operation::RegisterApplication {
            display_name: manifest.application.display_name.clone(),
            entrypoint,
            icon: package_icon(resolved).or(icon),
        };
        steps.push(register, None);
        steps.runs(resolved, scope, scope_open, &mut diagnostics);
        expected(resolved, sources, &mut diagnostics);
        let needs = needs(resolved, &mut diagnostics);
        unknown_inputs(manifest, &steps.operations, &mut diagnostics);
        kept_secrets(manifest, &steps.operations, &mut diagnostics);
        let prerequisites = prerequisites(manifest, target, sources, &mut diagnostics);
        if diagnostics.has_errors() {
            return (None, diagnostics);
        }
        inherit_owners(&steps.operations, &mut steps.owners);
        let choices = choices(manifest, resolved, &steps.owners, &steps.operations);
        let operations = steps.operations;
        let plan = Self {
            package: manifest.package.id.clone(),
            name: manifest.package.name.clone(),
            version: manifest.package.version.clone(),
            publisher: manifest.package.publisher.clone(),
            target,
            scope,
            scope_open,
            components: resolved.components.iter().map(str::to_owned).collect(),
            downgrade: manifest.install.downgrade,
            operations,
            choices,
            offered: Vec::new(),
            look: Some(Look {
                setup: manifest.install.look,
                accent: manifest.brand.accent,
                text: manifest.brand.text.clone(),
            }),
            prerequisites,
            update: manifest.update.as_ref().map(|u| u.feed.clone()),
            location: None,
            needs,
            untouched: Vec::new(),
            inputs: manifest.inputs.clone(),
            purge: manifest.purge.clone(),
            answers: BTreeMap::new(),
        };
        (Some(plan), diagnostics)
    }

    /// the plan with only the `chosen` optional components, plus what they
    /// depend on. operations of the others go, and so do folders nothing
    /// is installed into any more.
    #[must_use]
    pub fn select<'a>(&self, chosen: impl IntoIterator<Item = &'a str>) -> Self {
        let mut on: BTreeSet<&str> = BTreeSet::new();
        let required = self
            .choices
            .iter()
            .filter(|c| c.required)
            .map(|c| c.id.clone());
        let mut todo: Vec<String> = chosen
            .into_iter()
            .map(str::to_owned)
            .chain(required)
            .collect();
        while let Some(id) = todo.pop() {
            if let Some(choice) = self.choices.iter().find(|c| c.id == id)
                && on.insert(choice.id.as_str())
            {
                todo.extend(choice.depends.iter().cloned());
            }
        }
        let dropped: BTreeSet<usize> = self
            .choices
            .iter()
            .filter(|c| !on.contains(c.id.as_str()))
            .flat_map(|c| c.operations.iter().copied())
            .collect();
        // just for one person there are no rights to add a firewall rule;
        // the plan says so by leaving it out.
        let kept: Vec<Operation> = self
            .operations
            .iter()
            .enumerate()
            .filter(|(i, _)| !dropped.contains(i))
            .map(|(_, op)| op.clone())
            .filter(|op| {
                self.scope == Scope::Machine
                    || !matches!(op, Operation::AllowThroughFirewall { .. })
            })
            .collect();
        let mut needed = BTreeSet::new();
        for op in &kept {
            if let Operation::InstallFile { target, .. } = op {
                let mut dir = target.parent();
                while !dir.relative().is_empty() && needed.insert(dir.clone()) {
                    dir = dir.parent();
                }
            }
        }
        let operations = kept
            .into_iter()
            .filter(|op| match op {
                Operation::CreateDirectory { path } => needed.contains(path),
                _ => true,
            })
            .collect();
        let components = self
            .components
            .iter()
            .filter(|id| {
                self.choices
                    .iter()
                    .all(|c| c.id != **id || on.contains(c.id.as_str()))
            })
            .cloned()
            .collect();
        let offered = if self.choices.is_empty() {
            self.offered.clone()
        } else {
            self.choices.iter().map(|c| c.id.clone()).collect()
        };
        Self {
            components,
            operations,
            choices: Vec::new(),
            offered,
            ..self.clone()
        }
    }

    /// every field of the package's pages.
    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        self.inputs.iter().flat_map(|p| &p.fields)
    }

    /// the plan with an answer for every field put in where its
    /// `{input.<id>}` is: from `given`, else `earlier` (the installed
    /// version's), else the field's default.
    ///
    /// # Errors
    ///
    /// when `given` names a field there is not, an answer on a page not in
    /// `skipped` does not fit, or an update (`earlier` is `Some`) runs a
    /// program with a secret that was not given. secrets are not kept: a
    /// setting using one stays as it is, see [`Self::untouched`].
    pub fn answered(
        &self,
        given: &BTreeMap<String, String>,
        earlier: Option<&BTreeMap<String, String>>,
        skipped: &[String],
    ) -> Result<Self, String> {
        if let Some(unknown) = given.keys().find(|k| !self.fields().any(|f| &f.id == *k)) {
            let known: Vec<&str> = self.fields().map(|f| f.id.as_str()).collect();
            return Err(format!(
                "no field `{unknown}`; this package has {}",
                if known.is_empty() {
                    "none".to_owned()
                } else {
                    known.join(", ")
                }
            ));
        }
        let mut answers = BTreeMap::new();
        let mut lost = BTreeSet::new();
        for page in &self.inputs {
            for field in &page.fields {
                let secret = earlier.is_some() && field.secret();
                let new = given.get(&field.id).filter(|a| !(secret && a.is_empty()));
                if secret && new.is_none() {
                    lost.insert(field.id.as_str());
                    continue;
                }
                let answer = new
                    .or_else(|| {
                        earlier
                            .and_then(|e| e.get(&field.id))
                            .filter(|a| field.check(a).is_ok())
                    })
                    .cloned()
                    .unwrap_or_else(|| field.default.clone());
                if !skipped.contains(&page.id) {
                    field
                        .check(&answer)
                        .map_err(|problem| format!("{}: {problem}", field.label))?;
                }
                answers.insert(field.id.clone(), answer);
            }
        }
        let fill = |text: &str| fill_inputs(text, &answers);
        let uses_lost = |text: &str| input_ids(text).iter().any(|id| lost.contains(id));
        let mut untouched = Vec::new();
        let mut operations = Vec::new();
        for op in &self.operations {
            let mut op = op.clone();
            match &mut op {
                Operation::Change { place, edit, value } => {
                    if value.as_str().is_some_and(uses_lost) {
                        untouched.push((place.clone(), *edit));
                        continue;
                    }
                    let whole = value
                        .as_str()
                        .and_then(|t| t.strip_prefix("{input."))
                        .and_then(|t| t.strip_suffix('}'))
                        .and_then(|id| self.fields().find(|f| f.id == id));
                    *value = match whole {
                        Some(field) => field.value(&answers[&field.id]),
                        None => value
                            .as_str()
                            .map_or_else(|| value.clone(), |t| Value::text(fill(t))),
                    };
                }
                Operation::Run { command, undo, .. } => {
                    for c in std::iter::once(command).chain(undo.as_mut()) {
                        if let Some(id) = c
                            .arguments
                            .iter()
                            .flat_map(|a| input_ids(a))
                            .find(|id| lost.contains(id))
                        {
                            return Err(format!(
                                "`{id}` is secret and not kept, and a program needs it: give it again with `--set {id}=...`"
                            ));
                        }
                        c.arguments = c.arguments.iter().map(|a| fill(a)).collect();
                    }
                }
                Operation::CreateShortcut { arguments, .. }
                | Operation::InstallService { arguments, .. } => {
                    *arguments = arguments.iter().map(|a| fill(a)).collect();
                }
                _ => {}
            }
            operations.push(op);
        }
        Ok(Self {
            untouched,
            operations,
            answers,
            ..self.clone()
        })
    }

    /// what in this plan needs administrator rights, in words; empty when
    /// it installs without them.
    #[must_use]
    pub fn admin_reasons(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.scope == Scope::Machine {
            out.push("installing for everyone, into Program Files".to_owned());
        }
        for op in &self.operations {
            match op {
                Operation::AllowThroughFirewall { name, .. } if self.scope == Scope::Machine => {
                    out.push(format!("firewall rule {name}"));
                }
                Operation::InstallService {
                    id,
                    scope: Scope::Machine,
                    ..
                } => out.push(format!("Windows service {id}")),
                Operation::InstallDriver { inf, .. } => out.push(format!("driver {inf}")),
                Operation::TrustPublisher { .. } => {
                    out.push("trust the explorer menu's self-signed publisher".to_owned());
                }
                _ => {}
            }
        }
        for p in self.prerequisites.iter().filter(|p| p.admin) {
            out.push(format!("prerequisite {}, when it is missing", p.name));
        }
        out
    }

    /// the answers to remember for an update: all but secret ones.
    #[must_use]
    pub fn kept_answers(&self) -> BTreeMap<String, String> {
        self.answers
            .iter()
            .filter(|(id, _)| self.fields().any(|f| &f.id == *id && !f.secret()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// `text` with secret answers hidden.
    #[must_use]
    pub fn masked(&self, answers: &BTreeMap<String, String>, text: &str) -> String {
        answers
            .iter()
            .filter(|(id, value)| {
                !value.is_empty() && self.fields().any(|f| &f.id == *id && f.secret())
            })
            .fold(text.to_owned(), |held, (_, value)| {
                held.replace(value.as_str(), "••••••")
            })
    }

    /// the plan installing `{app}` into `dir`.
    #[must_use]
    pub fn at(&self, dir: &Path) -> Self {
        Self {
            location: Some(dir.to_path_buf()),
            ..self.clone()
        }
    }

    /// the plan installing for everyone or just this user, when the person
    /// installing may pick. PATH entries follow; `None` when the scope is
    /// fixed and `scope` is not it.
    #[must_use]
    pub fn in_scope(&self, scope: Scope) -> Option<Self> {
        if scope == self.scope {
            return Some(self.clone());
        }
        if !self.scope_open {
            return None;
        }
        // every step stays where it is: choices point at them by index.
        let operations = self
            .operations
            .iter()
            .map(|op| match op {
                Operation::AddPathEntry { directory, .. } => Operation::AddPathEntry {
                    directory: directory.clone(),
                    scope,
                },
                op => op.clone(),
            })
            .collect();
        Some(Self {
            scope,
            operations,
            ..self.clone()
        })
    }

    /// puts `ops` in front of the operation at `index`, the first of them
    /// owned by `owner`. the choices' indexes move with them.
    pub fn insert_before(&mut self, index: usize, ops: Vec<Operation>, owner: Option<&str>) {
        let added = ops.len();
        self.operations.splice(index..index, ops);
        for choice in &mut self.choices {
            for i in &mut choice.operations {
                if *i >= index {
                    *i += added;
                }
            }
            if owner == Some(choice.id.as_str()) {
                choice.operations.extend(index..index + added);
            }
        }
    }

    /// the optional components an update or repair keeps: those installed,
    /// not those left out, and the defaults for ones that are new.
    /// `installed` and `offered` come from the receipt.
    #[must_use]
    pub fn kept_choices(&self, installed: &[String], offered: &[String]) -> Vec<String> {
        self.choices
            .iter()
            .filter(|c| installed.contains(&c.id) || (c.default && !offered.contains(&c.id)))
            .map(|c| c.id.clone())
            .collect()
    }

    /// the plan as the defaults would install it.
    #[must_use]
    pub fn with_defaults(&self) -> Self {
        self.select(
            self.choices
                .iter()
                .filter(|c| c.default)
                .map(|c| c.id.as_str()),
        )
    }

    /// total payload bytes.
    #[must_use]
    pub fn payload_size(&self) -> u64 {
        self.operations
            .iter()
            .map(|op| match op {
                Operation::InstallFile { size, .. } => *size,
                _ => 0,
            })
            .sum()
    }
}

impl fmt::Display for InstallPlan {
    /// dry-run listing.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{} {} ({})", self.name, self.version, self.package)?;
        writeln!(f, "target: {}", self.target)?;
        if self.scope_open {
            writeln!(
                f,
                "scope: {}, or the other when picked at install",
                self.scope
            )?;
        } else {
            writeln!(f, "scope: {}", self.scope)?;
        }
        writeln!(f, "components: {}", self.components.join(", "))?;
        writeln!(f, "payload: {} bytes", self.payload_size())?;
        writeln!(f)?;
        for op in &self.operations {
            writeln!(f, "  {op}")?;
        }
        Ok(())
    }
}

/// operations in order, each with the component that brings it.
#[derive(Default)]
struct Steps {
    operations: Vec<Operation>,
    /// in step with `operations`.
    owners: Vec<Option<String>>,
}

impl Steps {
    /// a firewall rule per `firewall` line whose component is installed.
    fn firewall(
        &mut self,
        manifest: &Manifest,
        resolved: &Resolved,
        scope: Scope,
        scope_open: bool,
        diagnostics: &mut Diagnostics,
    ) {
        let mut names = BTreeSet::new();
        for rule in &resolved.firewall {
            if !resolved.components.contains(rule.component.as_deref()) {
                continue;
            }
            if scope_open {
                diagnostics.push(
                    Diagnostic::warning(
                        diagnostic::TARGET_CAPABILITY,
                        "an install just for one person cannot add a firewall rule; Windows asks the first time the program listens",
                    )
                    .at(rule.at.clone())
                    .help("installs for everyone add it"),
                );
            }
            if scope == Scope::User && !scope_open {
                diagnostics.push(
                    Diagnostic::error(
                        diagnostic::TARGET_CAPABILITY,
                        "a firewall rule needs an install for everyone; this package installs per user",
                    )
                    .at(rule.at.clone())
                    .help("use `scope machine` or `scope choose`; per user, Windows asks the first time the program listens"),
                );
                continue;
            }
            let program = resolved
                .files
                .iter()
                .find(|f| f.logical_id.as_deref() == Some(rule.app.as_str()))
                .map(|f| f.target.clone());
            let Some(program) = program else {
                diagnostics.push(
                    Diagnostic::error(
                        diagnostic::MANIFEST_REFERENCE,
                        format!("firewall: no `app {}` in this package", rule.app),
                    )
                    .at(rule.at.clone()),
                );
                continue;
            };
            let name = rule.name.clone().unwrap_or_else(|| {
                if manifest.application.entrypoint.as_deref() == Some(rule.app.as_str()) {
                    manifest.package.name.clone()
                } else {
                    format!("{} {}", manifest.package.name, rule.app)
                }
            });
            if !names.insert(name.clone()) {
                diagnostics.push(
                    Diagnostic::error(
                        diagnostic::MANIFEST_DUPLICATE,
                        format!("two firewall rules are called `{name}`"),
                    )
                    .at(rule.at.clone())
                    .help("give one its own name, like `firewall <app> \"Name\"`"),
                );
                continue;
            }
            let op = Operation::AllowThroughFirewall {
                name,
                program,
                public: rule.public,
                protocol: rule.protocol,
                ports: rule.ports.clone(),
            };
            self.push(op, rule.component.clone());
        }
    }

    /// a driver per `driver` line whose component is installed. a driver
    /// is for the whole machine, so it needs an install for everyone.
    fn drivers(
        &mut self,
        resolved: &Resolved,
        scope: Scope,
        scope_open: bool,
        diagnostics: &mut Diagnostics,
    ) {
        let mut seen = BTreeSet::new();
        let mut devices = BTreeSet::new();
        for driver in &resolved.drivers {
            if !resolved.components.contains(driver.component.as_deref()) {
                continue;
            }
            if scope == Scope::User || scope_open {
                diagnostics.push(
                    Diagnostic::error(
                        diagnostic::TARGET_CAPABILITY,
                        "a driver is for the whole machine and needs an install for everyone",
                    )
                    .at(driver.at.clone())
                    .help("use `scope machine`"),
                );
                continue;
            }
            if driver.inf.root != crate::manifest::Root::App {
                diagnostics.push(
                    Diagnostic::error(
                        diagnostic::MANIFEST_VALUE,
                        format!("driver: `{}` is outside the install folder", driver.inf),
                    )
                    .at(driver.at.clone())
                    .help("put the driver package under `{app}`, like `copy drivers/x -> {app}/drivers/x`"),
                );
                continue;
            }
            // copied folders are single files by now.
            let placed = self.operations.iter().any(
                |op| matches!(op, Operation::InstallFile { target, .. } if *target == driver.inf),
            );
            if !placed {
                diagnostics.push(
                    Diagnostic::error(
                        diagnostic::MANIFEST_REFERENCE,
                        format!("driver: nothing in this package installs `{}`", driver.inf),
                    )
                    .at(driver.at.clone())
                    .help("copy the driver package's folder there, like `copy drivers/x -> {app}/drivers/x`"),
                );
                continue;
            }
            if !seen.insert(driver.inf.clone()) {
                diagnostics.push(
                    Diagnostic::error(
                        diagnostic::MANIFEST_DUPLICATE,
                        format!("driver `{}` twice", driver.inf),
                    )
                    .at(driver.at.clone()),
                );
                continue;
            }
            if let Some(id) = driver
                .devices
                .iter()
                .find(|id| !devices.insert(id.to_ascii_lowercase()))
            {
                diagnostics.push(
                    Diagnostic::error(
                        diagnostic::MANIFEST_DUPLICATE,
                        format!("two drivers make device `{id}`"),
                    )
                    .at(driver.at.clone()),
                );
                continue;
            }
            let op = Operation::InstallDriver {
                inf: driver.inf.clone(),
                devices: driver.devices.clone(),
            };
            self.push(op, driver.component.clone());
        }
    }

    /// the top-level Explorer entry of Windows 11 when the Kagofile asks
    /// for one: trust for a self-signed publisher, then the entry. the
    /// handler, package and logo are placed by the build, before it.
    #[allow(clippy::too_many_lines)]
    fn explorer_menu(
        &mut self,
        manifest: &Manifest,
        resolved: &Resolved,
        target: Target,
        diagnostics: &mut Diagnostics,
    ) {
        let entries: Vec<&ExplorerMenu> = resolved
            .explorer_menus
            .iter()
            .filter(|e| resolved.components.contains(e.component.as_deref()))
            .collect();
        let Some(entry) = entries.first() else {
            return;
        };
        if target.os() != Os::Windows {
            diagnostics.push(
                Diagnostic::warning(
                    diagnostic::TARGET_CAPABILITY,
                    "an explorer menu is for Windows 11; this setup leaves it out",
                )
                .at(entry.at.clone()),
            );
            return;
        }
        if let Some(second) = entries.get(1) {
            diagnostics.push(
                Diagnostic::error(
                    diagnostic::MANIFEST_DUPLICATE,
                    "a package has one explorer menu for now",
                )
                .at(second.at.clone())
                .help("put the entries in two packages, or use one `on` line with all the places"),
            );
            return;
        }
        let publisher =
            explorer_menu::check_publisher(manifest.package.publisher.as_deref().unwrap_or(""));
        let name = explorer_menu::package_name(manifest.package.id.as_str());
        let version = &manifest.package.version;
        let fits = [version.major, version.minor, version.patch]
            .iter()
            .all(|n| *n <= 65535);
        let (publisher, name) = match (publisher, name) {
            (Ok(p), Ok(n)) => (p, n),
            (Err(e), _) | (_, Err(e)) => {
                diagnostics
                    .push(Diagnostic::error(diagnostic::MANIFEST_VALUE, e).at(entry.at.clone()));
                return;
            }
        };
        if !fits {
            diagnostics.push(
                Diagnostic::error(
                    diagnostic::MANIFEST_VALUE,
                    format!("explorer menu: version {version} has a part past 65535"),
                )
                .at(entry.at.clone()),
            );
            return;
        }
        let placed = |path: &SemanticPath| {
            self.operations
                .iter()
                .any(|op| matches!(op, Operation::InstallFile { target, .. } if target == path))
        };
        for (what, path) in std::iter::once(("program", Some(&entry.program)))
            .chain(std::iter::once(("icon", entry.icon.as_ref())))
            .filter_map(|(what, path)| path.map(|p| (what, p)))
        {
            if path.root != crate::manifest::Root::App || !placed(path) {
                diagnostics.push(
                    Diagnostic::error(
                        diagnostic::MANIFEST_REFERENCE,
                        format!("explorer menu {what}: `{path}` is not a file the install puts under {{app}}"),
                    )
                    .at(entry.at.clone())
                    .help("the program and icon are files of the package, like `{app}/ligase.exe`"),
                );
                return;
            }
        }
        let Ok(folder) = format!("{{app}}/{}", explorer_menu::FOLDER).parse::<SemanticPath>()
        else {
            return;
        };
        let owner = entry.component.clone();
        if manifest.sign.is_none() {
            self.push(
                Operation::TrustPublisher {
                    certificate: folder.join(explorer_menu::CERTIFICATE),
                    thumbprint: String::new(),
                },
                owner.clone(),
            );
        }
        self.push(
            Operation::ExplorerMenu {
                name,
                publisher,
                clsid: explorer_menu::clsid(manifest.package.id.as_str(), &entry.title),
                title: entry.title.clone(),
                program: entry.program.clone(),
                icon: entry.icon.clone(),
                arguments: entry.arguments.clone(),
                on: entry.on.clone(),
                folder,
            },
            owner,
        );
    }

    /// a change per `json`, `registry` and `env` line that applies.
    fn changes(
        &mut self,
        resolved: &Resolved,
        scope: Scope,
        scope_open: bool,
        diagnostics: &mut Diagnostics,
    ) {
        for c in &resolved.changes {
            if let Some(key) = hkcu_key(&c.place).filter(|_| scope == Scope::Machine) {
                diagnostics.push(
                    Diagnostic::warning(
                        diagnostic::INSTALL_SCOPE,
                        format!("`{key}` is the installing admin's own settings in an install for everyone, not those of who uses the app"),
                    )
                    .at(c.at.clone())
                    .help("use `HKLM\\...`, or `scope user`"),
                );
            }
            let everyone_only = matches!(&c.place, Place::Registry { key, .. }
            if key.split('\\').next().is_some_and(|h| {
                h.eq_ignore_ascii_case("HKLM") || h.eq_ignore_ascii_case("HKEY_LOCAL_MACHINE")
            }));
            if everyone_only && (scope == Scope::User || scope_open) {
                diagnostics.push(
                    Diagnostic::error(
                        diagnostic::INSTALL_SCOPE,
                        format!("`{}` is for everyone, but this package can install per user", c.place),
                    )
                    .at(c.at.clone())
                    .help("leave out `HKLM\\` so the value follows the install, or use `scope machine`"),
                );
                continue;
            }
            let op = Operation::Change {
                place: c.place.clone(),
                edit: c.edit,
                value: c.value.clone(),
            };
            self.push(op, c.component.clone());
        }
    }

    /// a step per `run` that applies. a program on the machine, outside
    /// the package, only runs for an install just for the person.
    fn runs(
        &mut self,
        resolved: &Resolved,
        scope: Scope,
        scope_open: bool,
        diagnostics: &mut Diagnostics,
    ) {
        for r in &resolved.runs {
            let outside = [Some(&r.command), r.undo.as_ref()]
                .into_iter()
                .flatten()
                .find(|c| matches!(c.program, super::Program::System { .. }));
            if let Some(c) = outside {
                if scope == Scope::Machine || scope_open {
                    diagnostics.push(
                        Diagnostic::error(
                            diagnostic::INSTALL_SCOPE,
                            format!("`run {c}` starts a program outside the package, which an install for everyone does not do"),
                        )
                        .at(r.run.at.clone())
                        .help("ship the program and run it as `{app}/...`, or use `scope user`"),
                    );
                    continue;
                }
                diagnostics.push(
                    Diagnostic::warning(
                        diagnostic::MANIFEST_REFERENCE,
                        format!(
                            "`run {c}` starts a program from the machine, not from the package"
                        ),
                    )
                    .at(r.run.at.clone()),
                );
            }
            let op = Operation::Run {
                phase: r.run.phase,
                command: r.command.clone(),
                undo: r.undo.clone(),
                required: r.run.required,
            };
            self.push(op, r.run.component.clone());
        }
    }

    fn push(&mut self, op: Operation, owner: Option<String>) {
        self.operations.push(op);
        self.owners.push(owner);
    }

    /// PATH entries, shortcuts and services.
    fn resources(
        &mut self,
        resolved: &Resolved,
        scope: Scope,
        icon: Option<&SemanticPath>,
        manifest: &Manifest,
        diagnostics: &mut Diagnostics,
    ) {
        for p in &resolved.paths {
            let op = Operation::AddPathEntry {
                directory: p.directory.clone(),
                scope: scope.of(p.scope),
            };
            self.push(op, p.component.clone());
        }
        for s in &resolved.shortcuts {
            // the main app's icon goes on shortcuts to the main app.
            let main =
                manifest.application.entrypoint.as_deref() == Some(s.shortcut.target.as_str());
            let op = Operation::CreateShortcut {
                name: s.shortcut.name.clone(),
                target: s.target.clone(),
                location: s.shortcut.location,
                arguments: s.shortcut.arguments.clone(),
                icon: icon.filter(|_| main).cloned(),
            };
            self.push(op, s.shortcut.component.clone());
        }
        for s in &resolved.services {
            // a Windows service needs an install for everyone.
            if scope == Scope::User && scope.of(s.service.scope) == Scope::Machine {
                diagnostics.push(
                    Diagnostic::error(
                        diagnostic::TARGET_CAPABILITY,
                        format!(
                            "service `{}` for everyone needs an install for everyone",
                            s.service.id
                        ),
                    )
                    .at(s.service.at.clone())
                    .help("use `scope machine` in the package, or `scope user` under the service to start it at sign-in"),
                );
                continue;
            }
            let op = Operation::InstallService {
                id: s.service.id.clone(),
                command: s.command.clone(),
                arguments: s.service.arguments.clone(),
                scope: scope.of(s.service.scope),
                name: s.service.name.clone(),
                manual: s.service.start == crate::manifest::ServiceStart::Manual,
                restart: s.service.restart != crate::manifest::ServiceRestart::Never,
            };
            self.push(op, s.service.component.clone());
        }
    }
}

/// with `scope choose`, PATH entries follow the pick, and a service has
/// to be a per-user sign-in item.
/// the package's own icon, for a suite whose entry isn't any one app.
fn package_icon(resolved: &Resolved) -> Option<SemanticPath> {
    resolved
        .files
        .iter()
        .find(|f| f.logical_id.as_deref() == Some("package-icon"))
        .map(|f| f.target.clone())
}

fn fixed_with_open_scope(resolved: &Resolved, diagnostics: &mut Diagnostics) {
    for p in &resolved.paths {
        if p.scope != ResourceScope::ResolvedInstall {
            diagnostics.push(Diagnostic::error(
                diagnostic::INSTALL_SCOPE,
                format!(
                    "PATH entry `{}` has its own scope, but with `scope choose` it follows the person's pick",
                    p.directory
                ),
            ));
        }
    }
    // a service is a sign-in item or a Windows service, two different
    // things, so it cannot follow the pick; and a Windows service cannot
    // be installed just for one person.
    for s in &resolved.services {
        if s.service.scope != ResourceScope::User {
            diagnostics.push(
                Diagnostic::error(
                    diagnostic::INSTALL_SCOPE,
                    format!(
                        "service `{}` cannot follow `scope choose`",
                        s.service.id
                    ),
                )
                .at(s.service.at.clone())
                .help("add `scope user` under it to start it at sign-in, or use `scope machine` in the package for a Windows service"),
            );
        }
    }
}

/// the manifest's prerequisites with their installers found. Windows only
/// for now: elsewhere they are left out with a warning.
fn prerequisites<S: Sources + ?Sized>(
    manifest: &Manifest,
    target: Target,
    sources: &S,
    diagnostics: &mut Diagnostics,
) -> Vec<Prerequisite> {
    if manifest.prerequisites.is_empty() {
        return Vec::new();
    }
    if target.os() != crate::package::Os::Windows {
        diagnostics.push(Diagnostic::warning(
            diagnostic::TARGET_CAPABILITY,
            format!("prerequisites run on Windows only; left out for {target}"),
        ));
        return Vec::new();
    }
    let mut out = Vec::new();
    for p in &manifest.prerequisites {
        match sources.locate(&p.file) {
            Ok(source) if source.is_file() => out.push(Prerequisite {
                id: p.id.clone(),
                name: p.name.clone(),
                file_name: source
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("setup.exe")
                    .to_owned(),
                source,
                arguments: p.arguments.clone(),
                check: p.check.clone(),
                admin: p.admin,
            }),
            Ok(source) => diagnostics.push(
                Diagnostic::error(
                    diagnostic::MANIFEST_REFERENCE,
                    format!(
                        "prerequisite `{}`: {} does not exist",
                        p.id,
                        source.display()
                    ),
                )
                .at(p.at.clone()),
            ),
            Err(e) => diagnostics.push(
                Diagnostic::error(
                    diagnostic::MANIFEST_REFERENCE,
                    format!("prerequisite `{}`: {e}", p.id),
                )
                .at(p.at.clone()),
            ),
        }
    }
    out
}

/// `{input.<id>}` in `text` replaced by the answer for that field.
fn fill_inputs(text: &str, answers: &BTreeMap<String, String>) -> String {
    let mut out = text.to_owned();
    for (id, answer) in answers {
        out = out.replace(&format!("{{input.{id}}}"), answer);
    }
    out
}

/// the field ids `text` uses as `{input.<id>}`.
fn input_ids(text: &str) -> Vec<&str> {
    text.match_indices("{input.")
        .filter_map(|(i, m)| {
            let rest = &text[i + m.len()..];
            rest.find('}').map(|end| &rest[..end])
        })
        .collect()
}

/// an error for each target two files install to, like a folder's file
/// and the same file named on its own. on Windows names match whatever
/// their case.
fn twice<'a>(
    targets: impl Iterator<Item = &'a SemanticPath>,
    target: Target,
    diagnostics: &mut Diagnostics,
) {
    let mut seen = BTreeSet::new();
    for path in targets {
        let mut key = path.to_string();
        if target.os() == crate::package::Os::Windows {
            key = key.to_lowercase();
        }
        if !seen.insert(key) {
            diagnostics.push(Diagnostic::error(
                diagnostic::RESOLVE_CONFLICT,
                format!("two files install to {path}"),
            ));
        }
    }
}

/// an error for each file target Windows cannot hold, like `aux.txt`.
fn windows_names<'a>(
    targets: impl Iterator<Item = &'a SemanticPath>,
    target: Target,
    diagnostics: &mut Diagnostics,
) {
    if target.os() != crate::package::Os::Windows {
        return;
    }
    for path in targets {
        if !path.segments().all(windows_name) {
            diagnostics.push(Diagnostic::error(
                diagnostic::MANIFEST_VALUE,
                format!("`{path}` cannot be a file name on Windows"),
            ));
        }
    }
}

/// whether Windows accepts one path segment as a name.
fn windows_name(segment: &str) -> bool {
    let base = segment
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let number = base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"));
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || number.is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"));
    let bad_char = segment.contains(|c: char| "<>:\"|?*".contains(c));
    !(reserved || bad_char || segment.ends_with('.') || segment.ends_with(' '))
}

/// the key of a registry place under HKCU, if it is one.
fn hkcu_key(place: &Place) -> Option<&str> {
    let Place::Registry { key, .. } = place else {
        return None;
    };
    let hive = key.split('\\').next()?;
    (hive.eq_ignore_ascii_case("HKCU") || hive.eq_ignore_ascii_case("HKEY_CURRENT_USER"))
        .then_some(key.as_str())
}

/// an error for each `{input.<id>}` with no such field.
fn unknown_inputs(manifest: &Manifest, operations: &[Operation], diagnostics: &mut Diagnostics) {
    let known = |id: &str| {
        manifest
            .inputs
            .iter()
            .flat_map(|p| &p.fields)
            .any(|f| f.id == id)
    };
    let mut texts: Vec<&str> = Vec::new();
    for op in operations {
        match op {
            Operation::Change { value, .. } => texts.extend(value.as_str()),
            Operation::Run { command, undo, .. } => {
                for c in std::iter::once(command).chain(undo) {
                    texts.extend(c.arguments.iter().map(String::as_str));
                }
            }
            Operation::CreateShortcut { arguments, .. }
            | Operation::InstallService { arguments, .. } => {
                texts.extend(arguments.iter().map(String::as_str));
            }
            _ => {}
        }
    }
    let mut reported = BTreeSet::new();
    for id in texts.into_iter().flat_map(input_ids) {
        if !known(id) && reported.insert(id) {
            diagnostics.push(
                Diagnostic::error(
                    diagnostic::MANIFEST_REFERENCE,
                    format!("`{{input.{id}}}`: no field `{id}` on any `page`"),
                )
                .help("add it to a page, like `page settings` then `text <id> \"Label\"`"),
            );
        }
    }
}

/// an error for each secret answer that would be kept where others can
/// read it: in the receipt (an `undo` or uninstall `run`), a shortcut or a
/// service's command line. a setting or an install `run` may use it.
fn kept_secrets(manifest: &Manifest, operations: &[Operation], diagnostics: &mut Diagnostics) {
    let secret = |id: &str| {
        manifest
            .inputs
            .iter()
            .flat_map(|p| &p.fields)
            .any(|f| f.id == id && f.secret())
    };
    let mut kept: Vec<&str> = Vec::new();
    for op in operations {
        match op {
            Operation::Run {
                phase,
                command,
                undo,
                ..
            } => {
                if *phase == crate::manifest::RunAt::Uninstall {
                    kept.extend(command.arguments.iter().map(String::as_str));
                }
                if let Some(c) = undo {
                    kept.extend(c.arguments.iter().map(String::as_str));
                }
            }
            Operation::CreateShortcut { arguments, .. }
            | Operation::InstallService { arguments, .. } => {
                kept.extend(arguments.iter().map(String::as_str));
            }
            _ => {}
        }
    }
    let mut reported = BTreeSet::new();
    for id in kept.into_iter().flat_map(input_ids) {
        if secret(id) && reported.insert(id) {
            diagnostics.push(
                Diagnostic::error(
                    diagnostic::MANIFEST_VALUE,
                    format!("`{{input.{id}}}` is secret, but this keeps it where others can read it"),
                )
                .help("use it in a setting or an install `run`, not in an `undo`, an uninstall `run`, a shortcut or a service"),
            );
        }
    }
}

/// what the resolved requirements need, with a diagnostic for each kago
/// cannot check yet.
fn needs(resolved: &Resolved, diagnostics: &mut Diagnostics) -> Vec<Need> {
    let mut out = Vec::new();
    for requirement in &resolved.requirements {
        match Need::from_requirement(requirement) {
            Ok(need) => out.push(need),
            Err(d) => diagnostics.push(d),
        }
    }
    out
}

/// an error for each `expect` file the build does not find.
fn expected<S: Sources + ?Sized>(resolved: &Resolved, sources: &S, diagnostics: &mut Diagnostics) {
    for e in &resolved.expects {
        if sources.locate(&e.source).is_ok_and(|p| p.exists()) {
            continue;
        }
        let message = e
            .message
            .clone()
            .unwrap_or_else(|| "the build needs it".to_owned());
        diagnostics.push(
            Diagnostic::error(
                diagnostic::INSTALL_SOURCE,
                format!("{} is missing: {message}", e.source),
            )
            .at(e.at.clone()),
        );
    }
}

/// an item outside any component that points at a component's file goes with that component.
fn inherit_owners(operations: &[Operation], owners: &mut [Option<String>]) {
    let installed: BTreeMap<&SemanticPath, usize> = operations
        .iter()
        .enumerate()
        .filter_map(|(i, op)| match op {
            Operation::InstallFile { target, .. } if owners[i].is_some() => Some((target, i)),
            _ => None,
        })
        .collect();
    let inherited: Vec<(usize, String)> = operations
        .iter()
        .enumerate()
        .filter(|(i, _)| owners[*i].is_none())
        .filter_map(|(i, op)| {
            let path = match op {
                Operation::CreateShortcut { target: path, .. }
                | Operation::InstallService { command: path, .. }
                | Operation::AllowThroughFirewall { program: path, .. }
                | Operation::ExplorerMenu { program: path, .. }
                | Operation::InstallDriver { inf: path, .. } => path,
                Operation::Run { command, .. } => match &command.program {
                    Program::Installed { path } => path,
                    Program::System { .. } => return None,
                },
                _ => return None,
            };
            let j = *installed.get(path)?;
            Some((i, owners[j].clone()?))
        })
        .collect();
    for (i, owner) in inherited {
        owners[i] = Some(owner);
    }
}

/// the optional components chosen in `resolved`, each with the operations
/// only it brings. `owners` names the component of every operation.
fn choices(
    manifest: &Manifest,
    resolved: &Resolved,
    owners: &[Option<String>],
    all: &[Operation],
) -> Vec<Choice> {
    manifest
        .components
        .iter()
        .filter(|c| resolved.components.contains(Some(&c.id)))
        .filter_map(|c| {
            let operations: Vec<usize> = owners
                .iter()
                .enumerate()
                .filter(|(_, owner)| owner.as_deref() == Some(c.id.as_str()))
                .map(|(i, _)| i)
                .collect();
            (!operations.is_empty()).then(|| Choice {
                id: c.id.clone(),
                name: c.name.clone(),
                description: c.description.clone(),
                default: c.default,
                required: c.required,
                depends: c.depends.clone(),
                size: operations
                    .iter()
                    .map(|i| match &all[*i] {
                        Operation::InstallFile { size, .. } => *size,
                        _ => 0,
                    })
                    .sum(),
                operations,
                detect: c.detect.clone(),
            })
        })
        .collect()
}

/// one payload file after directory expansion.
struct Payload {
    component: Option<String>,
    source: PathBuf,
    target: SemanticPath,
    size: u64,
    sha256: Digest,
    ownership: crate::manifest::Ownership,
}

/// `file` as payload entries. a directory source becomes every file under
/// it, sorted, mapped below `file.target`.
fn payload<S: Sources + ?Sized>(
    file: &File,
    sources: &S,
    out: &mut Vec<Payload>,
) -> Result<(), Diagnostic> {
    let error = |message: String| {
        Diagnostic::error(diagnostic::INSTALL_SOURCE, message).at(file.at.clone())
    };
    let source = sources.locate(&file.source).map_err(error)?;
    let meta = fs::metadata(&source)
        .map_err(|e| error(format!("cannot read payload `{}`: {e}", file.source)))?;
    if meta.is_file() {
        out.push(entry(&source, file.target.clone(), file)?);
        return Ok(());
    }
    let mut stack = vec![(source, file.target.clone())];
    while let Some((dir, target)) = stack.pop() {
        let mut children: Vec<_> = fs::read_dir(&dir)
            .and_then(Iterator::collect::<io::Result<Vec<_>>>)
            .map_err(|e| error(format!("cannot list `{}`: {e}", dir.display())))?;
        children.sort_by_key(fs::DirEntry::file_name);
        for child in children {
            let name = child.file_name();
            let Some(name) = name.to_str().filter(|n| crate::manifest::valid_segment(n)) else {
                return Err(error(format!(
                    "payload name `{}` under `{}` is not portable",
                    name.to_string_lossy(),
                    dir.display()
                )));
            };
            let path = child.path();
            let child_target = target.join(name);
            if path.is_dir() {
                stack.push((path, child_target));
            } else {
                out.push(entry(&path, child_target, file)?);
            }
        }
    }
    Ok(())
}

fn entry(source: &Path, target: SemanticPath, file: &File) -> Result<Payload, Diagnostic> {
    let (size, sha256) = hash(source).map_err(|e| {
        Diagnostic::error(
            diagnostic::INSTALL_SOURCE,
            format!("cannot read payload `{}`: {e}", source.display()),
        )
        .at(file.at.clone())
    })?;
    Ok(Payload {
        component: file.component.clone(),
        source: source.to_path_buf(),
        target,
        size,
        sha256,
        ownership: file.ownership,
    })
}

/// size and sha-256 of a file, streamed.
///
/// # Errors
///
/// when the file cannot be read.
pub fn hash(path: &Path) -> io::Result<(u64, Digest)> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 64 * 1024];
    let mut size = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok((size, Digest(hasher.finalize().into())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::{Selection, resolve};
    use crate::manifest::{Context, tests::AUREA};

    /// temp payload tree matching the AUREA example.
    fn payload_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kago-plan-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("dist/windows-x86_64")).unwrap();
        fs::create_dir_all(dir.join("themes/dark")).unwrap();
        fs::write(dir.join("dist/windows-x86_64/aurea.exe"), b"MZ fake").unwrap();
        fs::write(dir.join("themes/light.toml"), b"light").unwrap();
        fs::write(dir.join("themes/dark/main.toml"), b"dark").unwrap();
        dir
    }

    fn plan(dir: &Path) -> (Option<InstallPlan>, Diagnostics) {
        let m = Manifest::parse("Kagofile", AUREA).0.unwrap();
        let target: Target = "windows-x86_64".parse().unwrap();
        let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
            .0
            .unwrap();
        InstallPlan::build(&m, &r, target, Scope::User, dir)
    }

    #[test]
    fn drivers_need_an_install_for_everyone_and_a_file_in_place() {
        let dir = payload_dir("driver");
        fs::create_dir_all(dir.join("drv")).unwrap();
        fs::write(dir.join("drv/x.inf"), b"[Version]").unwrap();
        let build = |src: &str, scope: Scope| {
            let m = Manifest::parse("Kagofile", src).0.unwrap();
            let target: Target = "windows-x86_64".parse().unwrap();
            let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
                .0
                .unwrap();
            InstallPlan::build(&m, &r, target, scope, dir.as_path())
        };
        let aurea = AUREA.replace("  scope choose\n", "  scope machine\n");
        let src =
            format!("{aurea}copy drv -> {{app}}/drv\ndriver {{app}}/drv/x.inf\n  device Root\\X\n");
        let (p, d) = build(&src, Scope::Machine);
        assert!(!d.has_errors(), "{d:?}");
        let p = p.unwrap();
        assert!(p.operations.iter().any(|op| matches!(
            op,
            Operation::InstallDriver { devices, .. } if devices == &[r"Root\X"]
        )));
        assert!(p.admin_reasons().iter().any(|r| r.starts_with("driver ")));

        let (p, d) = build(&src, Scope::User);
        assert!(p.is_none() && d.has_errors(), "{d:?}");

        let missing = format!("{aurea}driver {{app}}/drv/x.inf\n");
        let (p, d) = build(&missing, Scope::Machine);
        assert!(p.is_none(), "{d:?}");
        assert!(
            d.0.iter()
                .any(|x| x.message.contains("nothing in this package installs"))
        );
    }

    #[test]
    fn builds_ordered_plan() {
        let dir = payload_dir("ordered");
        let (p, d) = plan(&dir);
        assert!(d.is_empty(), "{d:?}");
        let p = p.unwrap();
        let lines: Vec<String> = p.operations.iter().map(ToString::to_string).collect();
        assert_eq!(
            lines,
            [
                "mkdir     {app}/bin",
                "mkdir     {app}/themes",
                "mkdir     {app}/themes/dark",
                "file      {app}/bin/aurea.exe (7 bytes)",
                "file      {app}/themes/dark/main.toml (4 bytes)",
                "file      {app}/themes/light.toml (5 bytes)",
                "path      {app}/bin (user)",
                "shortcut  Aurea -> {app}/bin/aurea.exe (applications)",
                "register  Aurea",
            ]
        );
        assert_eq!(p.payload_size(), 16);
        assert_eq!(p.components, ["cli", "core"]);
        // same input, same plan.
        assert_eq!(plan(&dir).0.unwrap(), p);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn explorer_menus_trust_a_self_signed_publisher_before_their_package() {
        let dir = payload_dir("explorer");
        let src = format!(
            "{AUREA}explorer menu \"Open with Aurea\"\n  run {{app}}\\bin\\aurea.exe \"%1\"\n  on folders background\n"
        );
        let m = Manifest::parse("Kagofile", &src).0.unwrap();
        let target: Target = "windows-x86_64".parse().unwrap();
        let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
            .0
            .unwrap();
        let (p, d) = InstallPlan::build(&m, &r, target, Scope::User, dir.as_path());
        assert!(!d.has_errors(), "{d:?}");
        let p = p.unwrap();
        let trust = p
            .operations
            .iter()
            .position(|op| matches!(op, Operation::TrustPublisher { .. }))
            .expect("a self-signed publisher is trusted");
        let menu = p
            .operations
            .iter()
            .position(|op| matches!(op, Operation::ExplorerMenu { .. }))
            .expect("the entry");
        assert!(trust < menu, "trust comes first");
        let Operation::ExplorerMenu {
            name,
            publisher,
            clsid,
            program,
            on,
            folder,
            ..
        } = &p.operations[menu]
        else {
            unreachable!()
        };
        assert_eq!(name, "dev.eira.aurea");
        assert_eq!(publisher, "CN=Eira");
        assert_eq!(clsid.len(), 38, "{clsid}");
        assert_eq!(program.to_string(), "{app}/bin/aurea.exe");
        assert_eq!(
            on,
            &[
                crate::manifest::MenuItem::Folders,
                crate::manifest::MenuItem::Background
            ]
        );
        assert_eq!(folder.to_string(), "{app}/explorer-menu");
        assert_eq!(
            p.operations[menu].to_string(),
            "explorer  Open with Aurea -> {app}/bin/aurea.exe (folders, background)"
        );
        assert!(
            p.admin_reasons()
                .iter()
                .any(|r| r.starts_with("trust the explorer menu")),
            "{:?}",
            p.admin_reasons()
        );
    }

    #[test]
    fn explorer_menus_skip_other_systems_and_need_a_publisher() {
        let dir = payload_dir("explorer-linux");
        fs::create_dir_all(dir.join("dist/linux-x86_64")).unwrap();
        fs::write(dir.join("dist/linux-x86_64/aurea"), b"ELF fake").unwrap();
        let src = format!(
            "{AUREA}explorer menu \"Open with Aurea\"\n  run {{app}}/bin/aurea.exe\n  on files\n"
        );
        let m = Manifest::parse("Kagofile", &src).0.unwrap();
        let target: Target = "linux-x86_64".parse().unwrap();
        let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
            .0
            .unwrap();
        let (_, d) = InstallPlan::build(&m, &r, target, Scope::User, dir.as_path());
        assert!(d.iter().any(|d| d.message.contains("Windows 11")), "{d:?}");
        assert!(!d.has_errors(), "{d:?}");

        let no_publisher = src.replace("  publisher Eira\n", "");
        let m = Manifest::parse("Kagofile", &no_publisher).0.unwrap();
        let target: Target = "windows-x86_64".parse().unwrap();
        let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
            .0
            .unwrap();
        let (p, d) = InstallPlan::build(&m, &r, target, Scope::User, dir.as_path());
        assert!(p.is_none() && d.has_errors(), "{d:?}");
    }

    #[test]
    fn a_signed_publisher_needs_no_trust_step() {
        let dir = payload_dir("explorer-signed");
        let src = format!(
            "{AUREA}sign\n  certificate 1A2B3C4D5E6F\nexplorer menu \"Open with Aurea\"\n  run {{app}}/bin/aurea.exe \"%1\"\n  on files\n"
        );
        let m = Manifest::parse("Kagofile", &src).0.unwrap();
        let target: Target = "windows-x86_64".parse().unwrap();
        let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
            .0
            .unwrap();
        let (p, d) = InstallPlan::build(&m, &r, target, Scope::User, dir.as_path());
        assert!(!d.has_errors(), "{d:?}");
        let p = p.unwrap();
        assert!(
            !p.operations
                .iter()
                .any(|op| matches!(op, Operation::TrustPublisher { .. }))
        );
        assert!(
            p.operations
                .iter()
                .any(|op| matches!(op, Operation::ExplorerMenu { .. }))
        );
    }

    #[test]
    fn firewall_rules_need_an_install_for_everyone() {
        let dir = payload_dir("firewall");
        let build = |src: &str| {
            let m = Manifest::parse("Kagofile", src).0.unwrap();
            let target: Target = "windows-x86_64".parse().unwrap();
            let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
                .0
                .unwrap();
            InstallPlan::build(&m, &r, target, Scope::User, dir.as_path())
        };
        let open = format!("{AUREA}firewall main-executable\n");
        let (plan, d) = build(&open);
        // the person may pick an install just for them, which cannot add it.
        assert_eq!(
            d.iter().map(|d| d.severity).collect::<Vec<_>>(),
            [crate::diagnostic::Severity::Warning]
        );
        let plan = plan.unwrap();
        let everyone = plan.in_scope(Scope::Machine).unwrap();
        assert_eq!(
            everyone.operations.len(),
            plan.operations.len(),
            "choices point at steps by index"
        );
        assert!(
            !plan
                .with_defaults()
                .operations
                .iter()
                .any(|op| matches!(op, Operation::AllowThroughFirewall { .. })),
            "a plan just for one person leaves it out"
        );
        assert!(
            everyone
                .with_defaults()
                .operations
                .iter()
                .any(|op| matches!(op, Operation::AllowThroughFirewall { .. }))
        );
        assert!(plan.operations.iter().any(|op| matches!(
            op,
            Operation::AllowThroughFirewall { name, .. } if name == "Aurea"
        )));
        assert!(plan.admin_reasons().is_empty(), "per user it is left out");
        let everyone = plan.in_scope(Scope::Machine).unwrap().admin_reasons();
        assert_eq!(
            everyone,
            [
                "installing for everyone, into Program Files",
                "firewall rule Aurea"
            ]
        );
        let twice = format!("{open}firewall main-executable udp 9000\n");
        let (plan, d) = build(&twice);
        assert!(plan.is_none());
        assert!(d.iter().any(|d| d.code == diagnostic::MANIFEST_DUPLICATE));
        let fixed = open.replace("scope choose", "scope user");
        let (plan, d) = build(&fixed);
        assert!(plan.is_none());
        assert_eq!(d.0[0].code, diagnostic::TARGET_CAPABILITY);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_open_scope_moves_path_entries_with_the_pick() {
        let dir = payload_dir("scope");
        let p = plan(&dir).0.unwrap();
        assert!(p.scope_open, "the example says `scope choose`");
        let everyone = p.in_scope(Scope::Machine).unwrap();
        assert_eq!(everyone.scope, Scope::Machine);
        assert!(everyone.operations.iter().any(|op| matches!(
            op,
            Operation::AddPathEntry {
                scope: Scope::Machine,
                ..
            }
        )));
        let fixed = InstallPlan {
            scope_open: false,
            ..p
        };
        assert!(fixed.in_scope(Scope::Machine).is_none());
        assert!(fixed.in_scope(Scope::User).is_some());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn updates_keep_what_was_picked_and_default_new_parts() {
        let choice = |id: &str, default| Choice {
            id: id.into(),
            name: id.into(),
            description: None,
            default,
            required: false,
            depends: Vec::new(),
            operations: Vec::new(),
            size: 0,
            detect: None,
        };
        let dir = payload_dir("kept");
        let mut p = plan(&dir).0.unwrap();
        p.choices = vec![
            choice("desktop", false),
            choice("docs", true),
            choice("new-on", true),
            choice("new-off", false),
        ];
        let installed = ["desktop".to_owned()];
        let offered = ["desktop".to_owned(), "docs".to_owned()];
        assert_eq!(
            p.kept_choices(&installed, &offered),
            ["desktop", "new-on"],
            "docs was left out"
        );
        assert_eq!(p.select(["desktop"]).offered.len(), 4);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn optional_components_can_be_dropped_at_install() {
        let dir = payload_dir("choices");
        fs::create_dir_all(dir.join("docs/guide")).unwrap();
        fs::write(dir.join("docs/guide/intro.md"), b"intro").unwrap();
        let src = format!(
            "{AUREA}
component docs Documentation off
  copy docs
"
        );
        let m = Manifest::parse("Kagofile", &src).0.unwrap();
        let target: Target = "windows-x86_64".parse().unwrap();
        let all = Selection::with(&m, ["cli", "docs"]);
        let r = resolve(&m, &Context::target(target), all).0.unwrap();
        let p = InstallPlan::build(&m, &r, target, Scope::User, dir.as_path())
            .0
            .unwrap();
        let ids: Vec<(&str, bool)> = p
            .choices
            .iter()
            .map(|c| (c.id.as_str(), c.default))
            .collect();
        assert_eq!(ids, [("core", true), ("cli", true), ("docs", false)]);
        assert!(p.choices[0].required, "core is shown, locked");
        assert_eq!(p.choices[2].size, 5, "docs/guide/intro.md");

        let defaults = p.with_defaults();
        assert_eq!(defaults.choices.len(), 0);
        assert_eq!(defaults.components, ["cli", "core"]);
        let text = defaults.to_string();
        assert!(text.contains("path      {app}/bin"), "{text}");
        assert!(!text.contains("docs"), "docs folders go too: {text}");

        let bare = p.select([]);
        assert!(!bare.to_string().contains("path      "));
        assert_eq!(bare.components, ["core"]);

        let everything = p.select(["docs"]);
        assert!(
            everything
                .to_string()
                .contains("mkdir     {app}/docs/guide")
        );
        assert!(
            everything
                .to_string()
                .contains("file      {app}/docs/guide/intro.md")
        );
        assert!(!everything.to_string().contains("path      "));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn answers_go_where_their_fields_are_used() {
        let dir = payload_dir("answers");
        let build = |extra: &str| {
            let src = format!(
                "{AUREA}\npage server \"Server\"\n  text host \"Address\" default=localhost\n  number port \"Port\" default=9000 min=1\n  check telemetry \"Usage data\" off\n  text key \"Key\" secret\n{extra}"
            );
            let m = Manifest::parse("Kagofile", &src).0.unwrap();
            let target: Target = "windows-x86_64".parse().unwrap();
            let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
                .0
                .unwrap();
            InstallPlan::build(&m, &r, target, Scope::User, dir.as_path())
        };
        let (plan, d) = build(
            "json {config}/s.json\n  set port {input.port}\n  set url http://{input.host}:{input.port}\n  set on {input.telemetry}\nrun main-executable --key={input.key}\n",
        );
        assert!(d.is_empty(), "{d:?}");
        let plan = plan.unwrap();
        let given = BTreeMap::from([
            ("host".to_owned(), "example.com".to_owned()),
            ("key".to_owned(), "s3cret".to_owned()),
        ]);
        let earlier = BTreeMap::from([("port".to_owned(), "8080".to_owned())]);
        let answered = plan.answered(&given, Some(&earlier), &[]).unwrap();
        let without = BTreeMap::from([("host".to_owned(), "example.com".to_owned())]);
        assert!(
            plan.answered(&without, Some(&earlier), &[])
                .unwrap_err()
                .contains("--set key="),
            "a program that needs the secret asks for it again"
        );
        let values: Vec<&Value> = answered
            .operations
            .iter()
            .filter_map(|op| match op {
                Operation::Change { value, .. } => Some(value),
                _ => None,
            })
            .collect();
        assert_eq!(*values[0], Value(8080.into()), "a number stays a number");
        assert_eq!(values[1].as_str(), Some("http://example.com:8080"));
        assert_eq!(*values[2], Value(false.into()));
        assert!(answered.to_string().contains("--key=s3cret"));
        let shown = plan.masked(&given, "main-executable --key=s3cret --host=example.com");
        assert_eq!(shown, "main-executable --key=•••••• --host=example.com");
        let kept = answered.kept_answers();
        assert!(!kept.contains_key("key"), "secrets are not kept");
        assert_eq!(kept["host"], "example.com");

        let wrong = BTreeMap::from([("nope".to_owned(), "x".to_owned())]);
        assert!(
            plan.answered(&wrong, None, &[])
                .unwrap_err()
                .contains("no field `nope`")
        );
        let bad = BTreeMap::from([("port".to_owned(), "0".to_owned())]);
        assert!(plan.answered(&bad, None, &[]).is_err());
        let page = plan.inputs[0].id.clone();
        assert!(
            plan.answered(&bad, None, &[page]).is_ok(),
            "a skipped page is not checked"
        );

        let (plan, d) = build("env set X {input.missing}\n");
        assert!(plan.is_none());
        assert_eq!(
            d.iter().map(|d| d.code).collect::<Vec<_>>(),
            [diagnostic::MANIFEST_REFERENCE]
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_folder_s_file_and_a_file_on_the_same_target_conflict() {
        let dir = payload_dir("folder-twice");
        let src = format!("{AUREA}\ncopy themes/light.toml -> {{app}}/themes/Light.toml\n");
        let m = Manifest::parse("Kagofile", &src).0.unwrap();
        let target: Target = "windows-x86_64".parse().unwrap();
        let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
            .0
            .unwrap();
        let (_, d) = InstallPlan::build(&m, &r, target, Scope::Machine, dir.as_path());
        assert!(
            d.iter().any(|d| d.code == diagnostic::RESOLVE_CONFLICT),
            "{d:?}"
        );
    }

    #[test]
    fn windows_reserved_names_are_not_file_names() {
        let dir = payload_dir("reserved-names");
        let target: Target = "windows-x86_64".parse().unwrap();
        let named = |name: &str| {
            let src = format!("{AUREA}\ncopy themes/light.toml -> {{app}}/{name}\n");
            let m = Manifest::parse("Kagofile", &src).0.unwrap();
            let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
                .0
                .unwrap();
            let (_, d) = InstallPlan::build(&m, &r, target, Scope::Machine, dir.as_path());
            d.iter().any(|d| {
                d.code == diagnostic::MANIFEST_VALUE
                    && d.message.contains("cannot be a file name on Windows")
            })
        };
        assert!(named("aux.txt"));
        assert!(named("Com1.log"));
        assert!(named("a?b.txt"));
        assert!(named("trailing."));
        assert!(!named("auxiliary.txt"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hkcu_values_in_an_install_for_everyone_warn() {
        let dir = payload_dir("hkcu-scope");
        let target: Target = "windows-x86_64".parse().unwrap();
        let build = |scope: Scope| {
            let src = format!("{AUREA}\nregistry HKCU\\Software\\Kago\n  set Mode on\n");
            let m = Manifest::parse("Kagofile", &src).0.unwrap();
            let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
                .0
                .unwrap();
            InstallPlan::build(&m, &r, target, scope, dir.as_path())
        };
        let (p, d) = build(Scope::Machine);
        assert!(p.is_some(), "a warning does not stop the plan: {d:?}");
        assert!(
            d.iter().any(|d| d.code == diagnostic::INSTALL_SCOPE
                && d.severity == crate::diagnostic::Severity::Warning
                && d.message.contains("`HKCU\\Software\\Kago`")),
            "{d:?}"
        );
        let (_, d) = build(Scope::User);
        assert!(
            d.iter().all(|d| d.code != diagnostic::INSTALL_SCOPE),
            "{d:?}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn firewall_rules_follow_their_when() {
        let dir = payload_dir("firewall-when");
        let src = format!("{AUREA}\nwhen aarch64\n  firewall main-executable\n");
        let m = Manifest::parse("Kagofile", &src).0.unwrap();
        let target: Target = "windows-x86_64".parse().unwrap();
        let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
            .0
            .unwrap();
        let plan = InstallPlan::build(&m, &r, target, Scope::Machine, dir.as_path())
            .0
            .unwrap();
        assert!(
            !plan
                .operations
                .iter()
                .any(|op| matches!(op, Operation::AllowThroughFirewall { .. })),
            "only for aarch64"
        );
    }

    #[test]
    fn shortcuts_follow_the_component_of_their_app() {
        let dir = payload_dir("shortcut-owner");
        let src = format!(
            "{AUREA}\ncomponent extra \"Extra\" off\n  app helper\n    windows x86_64 dist/windows-x86_64/aurea.exe -> {{app}}/helper.exe\nshortcut \"Helper\" -> helper\n"
        );
        let (m, d) = Manifest::parse("Kagofile", &src);
        let m = m.unwrap_or_else(|| panic!("{d:?}"));
        let target: Target = "windows-x86_64".parse().unwrap();
        let (r, d) = resolve(&m, &Context::target(target), Selection::with(&m, ["extra"]));
        let r = r.unwrap_or_else(|| panic!("{d:?}"));
        let (p, d) = InstallPlan::build(&m, &r, target, Scope::Machine, dir.as_path());
        let plan = p.unwrap_or_else(|| panic!("{d:?}"));
        let has_helper = |p: &InstallPlan| {
            p.operations.iter().any(|op| {
                matches!(op, Operation::CreateShortcut { name, .. } if name.as_str() == "Helper")
            })
        };
        assert!(!has_helper(&plan.with_defaults()), "dropped with its app");
        assert!(has_helper(&plan.select(["extra"])), "kept with its app");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn secret_answers_are_never_kept_where_others_read() {
        let dir = payload_dir("secrets");
        let build = |extra: &str| {
            let src =
                format!("{AUREA}\npage login \"Login\"\n  text token \"Token\" secret\n{extra}");
            let m = Manifest::parse("Kagofile", &src).0.unwrap();
            let target: Target = "windows-x86_64".parse().unwrap();
            let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
                .0
                .unwrap();
            InstallPlan::build(&m, &r, target, Scope::Machine, dir.as_path()).1
        };
        assert!(
            build("run main-executable --login {input.token}\n").is_empty(),
            "an install run may use it"
        );
        let d =
            build("run main-executable --setup\n  undo main-executable --logout {input.token}\n");
        assert!(
            d.iter().any(|d| d.message.contains("input.token")),
            "the undo is kept in the receipt: {d:?}"
        );
    }

    #[test]
    fn runs_start_package_programs_and_others_only_per_user() {
        let dir = payload_dir("runs");
        let build = |extra: &str, scope: Scope| {
            let src = format!("{AUREA}\n{extra}");
            let m = Manifest::parse("Kagofile", &src).0.unwrap();
            let target: Target = "windows-x86_64".parse().unwrap();
            let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
                .0
                .unwrap();
            InstallPlan::build(&m, &r, target, scope, dir.as_path())
        };
        let (p, d) = build(
            "run main-executable --setup {app}\n  undo main-executable --remove\n",
            Scope::Machine,
        );
        assert!(d.is_empty(), "{d:?}");
        assert!(
            p.unwrap()
                .to_string()
                .contains("run       {app}/bin/aurea.exe --setup {app} (at install)")
        );
        let (p, d) = build("run regsvr32 /s {app}/x.dll\n", Scope::Machine);
        assert!(p.is_none());
        assert_eq!(
            d.iter().map(|d| d.code).collect::<Vec<_>>(),
            [diagnostic::INSTALL_SCOPE]
        );
        let src = format!("{AUREA}\nrun regsvr32 /s x.dll\n")
            .replace("  scope choose\n", "  scope user\n");
        let m = Manifest::parse("Kagofile", &src).0.unwrap();
        let target: Target = "windows-x86_64".parse().unwrap();
        let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
            .0
            .unwrap();
        let (p, d) = InstallPlan::build(&m, &r, target, Scope::User, dir.as_path());
        assert!(p.is_some(), "per user it only warns: {d:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_package_icon_goes_on_the_uninstall_entry_and_not_the_shortcut() {
        let dir = std::env::temp_dir().join(format!("kago-plan-suite-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("tool.exe"), b"MZ").unwrap();
        fs::write(dir.join("tool.ico"), b"ico").unwrap();
        fs::write(dir.join("suite.ico"), b"ico").unwrap();
        let src = "package dev.x.suite
  version 1.0.0
  icon windows suite.ico
app tool
  windows tool.exe
  icon windows tool.ico
shortcut
";
        let m = Manifest::parse("Kagofile", src).0.unwrap();
        assert!(m.application.icons[0].source.ends_with("suite.ico"));
        let target: Target = "windows-x86_64".parse().unwrap();
        let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
            .0
            .unwrap();
        let p = InstallPlan::build(&m, &r, target, Scope::User, dir.as_path())
            .0
            .unwrap();
        let suite: SemanticPath = "{app}/suite.ico".parse().unwrap();
        let tool: SemanticPath = "{app}/tool.ico".parse().unwrap();
        assert!(p.operations.iter().any(
            |op| matches!(op, Operation::RegisterApplication { icon: Some(i), .. } if *i == suite)
        ));
        assert!(
            p.operations.iter().any(
                |op| matches!(op, Operation::CreateShortcut { icon: Some(i), .. } if *i == tool)
            )
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_app_icon_is_installed_for_shortcuts_and_the_uninstall_entry() {
        let dir = std::env::temp_dir().join(format!("kago-plan-icon-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("tool.exe"), b"MZ").unwrap();
        fs::write(dir.join("tool.ico"), b"ico").unwrap();
        let src = "package dev.x.tool
  version 1.0.0
app tool
  windows tool.exe
  icon windows tool.ico
shortcut
";
        let m = Manifest::parse("Kagofile", src).0.unwrap();
        let target: Target = "windows-x86_64".parse().unwrap();
        let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
            .0
            .unwrap();
        let p = InstallPlan::build(&m, &r, target, Scope::User, dir.as_path())
            .0
            .unwrap();
        let icon: SemanticPath = "{app}/tool.ico".parse().unwrap();
        assert!(
            p.operations
                .iter()
                .any(|op| matches!(op, Operation::InstallFile { target, .. } if *target == icon))
        );
        assert!(
            p.operations.iter().any(
                |op| matches!(op, Operation::CreateShortcut { icon: Some(i), .. } if *i == icon)
            )
        );
        assert!(p.operations.iter().any(
            |op| matches!(op, Operation::RegisterApplication { icon: Some(i), .. } if *i == icon)
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hashes_payload() {
        let dir = payload_dir("hash");
        let (size, digest) = hash(&dir.join("themes/light.toml")).unwrap();
        assert_eq!(size, 5);
        assert_eq!(
            digest.to_string(),
            "99a7026172d42714d0293e5598ec1c8e8260d7d0c4b8582ad002c1883494e216"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_payload_is_an_error() {
        let dir = payload_dir("missing");
        fs::remove_file(dir.join("dist/windows-x86_64/aurea.exe")).unwrap();
        let (p, d) = plan(&dir);
        assert!(p.is_none());
        assert_eq!(d.iter().next().unwrap().code, diagnostic::INSTALL_SOURCE);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_suite_plan_holds_only_its_own_components() {
        let dir = payload_dir("suite-plan");
        let src = "package dev.x.suite
  name Suite
  version 1.0.0
  scope user

component core \"Core\"
  app core
    windows dist/windows-x86_64/aurea.exe

component cli \"Tools\"
  copy themes

suite \"Suite Core\" core
suite \"Suite Tools\" cli
";
        let m = Manifest::parse("Kagofile", src).0.unwrap();
        let target: Target = "windows-x86_64".parse().unwrap();
        let plan_for = |i: usize| {
            let own = m.for_suite(&m.suites[i]).unwrap();
            let picked = m.suites[i].components.iter().map(String::as_str);
            let selection = Selection::with(&own, picked);
            let r = resolve(&own, &Context::target(target), selection)
                .0
                .unwrap();
            InstallPlan::build(&own, &r, target, Scope::User, dir.as_path())
                .0
                .unwrap()
        };
        let core = plan_for(0);
        let tools = plan_for(1);
        assert_ne!(core.package, tools.package);
        assert_ne!(core.name, tools.name);
        // the program belongs to core and stays out of the tools setup.
        let program = |p: &InstallPlan| {
            p.operations
                .iter()
                .filter(|op| matches!(op, Operation::InstallFile { source, .. } if source.ends_with("aurea.exe")))
                .count()
        };
        assert_eq!(program(&core), 1);
        assert_eq!(program(&tools), 0);
        fs::remove_dir_all(dir).unwrap();
    }
}
