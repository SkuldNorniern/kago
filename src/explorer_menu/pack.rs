//! the build side of the explorer menu: the handler dll, the sparse package
//! and its signature, put into the setup as ordinary files. the tools sit
//! behind [`Toolchain`], so tests never run them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::manifest::{Sparse, manifest};
use super::{CERTIFICATE, FOLDER, LIBRARY, LOGO, PACKAGE};
use crate::install::{InstallPlan, Operation};
use crate::manifest::{Ownership, Sign, SignKey};
use crate::package::Target;

/// the key a package is signed with.
pub enum Signing<'a> {
    /// the Kagofile's `sign` key.
    Kagofile { sign: &'a Sign, base: &'a Path },
    /// the project's self-signed publisher.
    SelfSigned(&'a SelfSigned),
}

/// a self-signed publisher, made once per project under `.kago/explorer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfSigned {
    /// `CN=<publisher>`.
    pub subject: String,
    /// the private key, with its password.
    pub pfx: PathBuf,
    pub password: String,
    /// the public certificate, the file the install trusts.
    pub cer: PathBuf,
    /// SHA-1 of the certificate, 40 hex digits.
    pub thumbprint: String,
}

/// the tools the build runs.
pub trait Toolchain {
    /// the handler dll for `target`.
    ///
    /// # Errors
    ///
    /// when it cannot be built or found.
    fn library(&self, target: Target) -> Result<PathBuf, String>;

    /// packs the folder `dir`, which holds only `AppxManifest.xml`, into `out`.
    ///
    /// # Errors
    ///
    /// with the packer's message.
    fn pack(&self, dir: &Path, out: &Path) -> Result<(), String>;

    /// signs the package `file`.
    ///
    /// # Errors
    ///
    /// with the signing tool's message.
    fn sign(&self, file: &Path, signing: &Signing, description: &str) -> Result<(), String>;

    /// the subject of the certificate a `sign` key signs with, `CN=...`;
    /// `None` when it cannot be read here.
    ///
    /// # Errors
    ///
    /// when the certificate is not there, or its password is not given.
    fn key_subject(&self, sign: &Sign, base: &Path) -> Result<Option<String>, String>;

    /// the self-signed publisher `subject` in `dir`: the one there, or a new one.
    ///
    /// # Errors
    ///
    /// when the one there is for another subject, or a new one cannot be made.
    fn self_signed(&self, subject: &str, dir: &Path) -> Result<SelfSigned, String>;
}

/// makes the explorer menu's files for `plan` and puts them in front of its
/// entry: the handler, the package, the logo and, when self-signed, the
/// certificate. the trust step gets the certificate's thumbprint. `work` holds
/// the files until the setup or the install has copied them.
///
/// # Errors
///
/// when a file cannot be made, packed, signed or read.
#[allow(clippy::too_many_lines)]
pub fn attach(
    plan: &mut InstallPlan,
    base: &Path,
    work: &Path,
    sign: Option<&Sign>,
    tools: &dyn Toolchain,
) -> Result<(), String> {
    let Some(menu) = plan
        .operations
        .iter()
        .position(|op| matches!(op, Operation::ExplorerMenu { .. }))
    else {
        return Ok(());
    };
    let Operation::ExplorerMenu {
        name,
        publisher,
        clsid,
        title,
        program,
        on,
        folder,
        ..
    } = plan.operations[menu].clone()
    else {
        return Ok(());
    };
    let owner = plan
        .choices
        .iter()
        .find(|c| c.operations.contains(&menu))
        .map(|c| c.id.clone());
    if let Some(sign) = sign
        && let Some(subject) = tools.key_subject(sign, base)?
        && subject != publisher
    {
        return Err(format!(
            "the signing certificate is {subject}, but the explorer menu's publisher is {publisher}; Windows only takes a package signed for its publisher, so set `publisher` to match the certificate"
        ));
    }
    let made = match sign {
        Some(_) => None,
        None => Some(tools.self_signed(&publisher, &base.join(".kago").join("explorer"))?),
    };
    let signing = match (sign, made.as_ref()) {
        (Some(sign), _) => Signing::Kagofile { sign, base },
        (None, Some(key)) => Signing::SelfSigned(key),
        (None, None) => return Err("no key to sign the explorer menu with".to_owned()),
    };
    fs::create_dir_all(work).map_err(|e| format!("{}: {e}", work.display()))?;
    let dir = work.join("manifest");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let verb = format!(
        "Kago{}",
        clsid
            .chars()
            .filter(char::is_ascii_hexdigit)
            .take(8)
            .collect::<String>()
    );
    let executable = program.relative().replace('/', "\\");
    let text = manifest(&Sparse {
        name: &name,
        publisher: &publisher,
        publisher_name: publisher.trim_start_matches("CN="),
        display_name: &plan.name,
        version: &sparse_version(&plan.version),
        clsid: &clsid,
        verb: &verb,
        title: &title,
        on: &on,
        executable: &executable,
        library: &format!(r"{FOLDER}\{LIBRARY}"),
        logo: &format!(r"{FOLDER}\{LOGO}"),
    });
    let manifest_file = dir.join("AppxManifest.xml");
    fs::write(&manifest_file, text).map_err(|e| format!("{}: {e}", manifest_file.display()))?;
    let package = work.join(PACKAGE);
    tools.pack(&dir, &package)?;
    tools.sign(&package, &signing, &plan.name)?;
    let logo = work.join(LOGO);
    write_logo(&logo)?;
    let mut files = vec![
        (tools.library(plan.target)?, LIBRARY),
        (package, PACKAGE),
        (logo, LOGO),
    ];
    let trust = made.as_ref().map(|key| key.thumbprint.clone());
    if let Some(key) = &made {
        files.push((key.cer.clone(), CERTIFICATE));
    }
    let mut ops = Vec::new();
    for (source, file) in files {
        let (size, sha256) =
            crate::install::hash(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        ops.push(Operation::InstallFile {
            source,
            target: folder.join(file),
            size,
            sha256,
            ownership: Ownership::Owned,
        });
    }
    let mut at = menu;
    if let Some(thumbprint) = trust {
        let trust_at = plan
            .operations
            .iter()
            .position(|op| matches!(op, Operation::TrustPublisher { .. }));
        if let Some(i) = trust_at {
            if let Operation::TrustPublisher { thumbprint: t, .. } = &mut plan.operations[i] {
                *t = thumbprint;
            }
            at = i;
        }
    }
    plan.insert_before(at, ops, owner.as_deref());
    Ok(())
}

/// `a.b.c` as the four numbers a package version takes.
fn sparse_version(version: &crate::package::Version) -> String {
    format!("{}.{}.{}.0", version.major, version.minor, version.patch)
}

/// a plain tile in the app's colour, the logo a sparse package shows.
fn write_logo(path: &Path) -> Result<(), String> {
    const SIZE: u32 = 150;
    let file = fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), SIZE, SIZE);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let pixels: Vec<u8> = (0..SIZE * SIZE)
        .flat_map(|_| [0x66, 0x67, 0xab, 0xff])
        .collect();
    writer
        .write_image_data(&pixels)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// the build tools: the dll from this workspace, and the Windows SDK's
/// `makeappx` and `signtool`, with PowerShell for a new self-signed publisher.
pub struct Tools;

impl Toolchain for Tools {
    fn library(&self, target: Target) -> Result<PathBuf, String> {
        if let Some(path) = std::env::var_os("KAGO_EXPLORER_DLL") {
            let path = PathBuf::from(path);
            return if path.is_file() {
                Ok(path)
            } else {
                Err(format!(
                    "KAGO_EXPLORER_DLL: {} is not a file",
                    path.display()
                ))
            };
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let output = Command::new("cargo")
            .current_dir(root)
            .args([
                "build",
                "-p",
                "kago-explorer",
                "--release",
                "--target",
                target.triple(),
                "--message-format=json",
            ])
            .output()
            .map_err(|e| format!("cannot run cargo to build the explorer menu handler: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "cannot build the explorer menu handler for {}; install that rust target, or set KAGO_EXPLORER_DLL to a built kago_explorer.dll",
                target.triple()
            ));
        }
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find_map(|v| {
                let built =
                    v["reason"] == "compiler-artifact" && v["target"]["name"] == "kago_explorer";
                built.then(|| {
                    v["filenames"]
                        .as_array()?
                        .iter()
                        .filter_map(|f| f.as_str())
                        .find(|f| f.to_ascii_lowercase().ends_with(".dll"))
                        .map(PathBuf::from)
                })?
            })
            .ok_or_else(|| "cargo built no kago_explorer.dll".to_owned())
    }

    fn pack(&self, dir: &Path, out: &Path) -> Result<(), String> {
        let tool = crate::sign::sdk_tool("makeappx", "KAGO_MAKEAPPX").ok_or(
            "makeappx not found; install the Windows SDK, or set KAGO_MAKEAPPX to makeappx.exe",
        )?;
        let output = Command::new(&tool)
            .arg("pack")
            .arg("/d")
            .arg(dir)
            .arg("/p")
            .arg(out)
            .args(["/nv", "/o"])
            .output()
            .map_err(|e| format!("cannot run {}: {e}", tool.display()))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "makeappx failed: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ))
        }
    }

    fn sign(&self, file: &Path, signing: &Signing, description: &str) -> Result<(), String> {
        match signing {
            Signing::Kagofile { sign, base } => {
                crate::sign::Signer::new(sign, base)?.sign(file, description, None)
            }
            Signing::SelfSigned(key) => {
                let tool = crate::sign::sdk_tool("signtool", "KAGO_SIGNTOOL")
                    .ok_or("signtool not found; install the Windows SDK, or set KAGO_SIGNTOOL")?;
                let output = Command::new(&tool)
                    .args(["sign", "/fd", "SHA256", "/f"])
                    .arg(&key.pfx)
                    .args(["/p", &key.password])
                    .arg(file)
                    .output()
                    .map_err(|e| format!("cannot run {}: {e}", tool.display()))?;
                if output.status.success() {
                    Ok(())
                } else {
                    Err(format!(
                        "signing {} failed: {}",
                        file.display(),
                        String::from_utf8_lossy(&output.stderr).trim()
                    ))
                }
            }
        }
    }

    fn key_subject(&self, sign: &Sign, base: &Path) -> Result<Option<String>, String> {
        let (script, env) = match &sign.key {
            SignKey::Certificate {
                thumbprint,
                machine,
            } => {
                let store = if *machine {
                    "LocalMachine"
                } else {
                    "CurrentUser"
                };
                let thumb = thumbprint.value()?.replace(' ', "");
                (
                    format!("(Get-Item -LiteralPath 'Cert:\\{store}\\My\\{thumb}').Subject"),
                    Vec::new(),
                )
            }
            SignKey::Pfx { file, password } => {
                let mut env = Vec::new();
                if let Some(name) = password {
                    env.push((
                        "KAGO_KEY_PASSWORD".to_owned(),
                        std::env::var(name)
                            .map_err(|_| format!("environment variable {name} is not set"))?,
                    ));
                }
                let pw = if password.is_some() {
                    "$env:KAGO_KEY_PASSWORD"
                } else {
                    "''"
                };
                (
                    format!(
                        "(New-Object System.Security.Cryptography.X509Certificates.X509Certificate2 -ArgumentList '{}', {pw}).Subject",
                        base.join(file).display()
                    ),
                    env,
                )
            }
            SignKey::Azure { .. } => return Ok(None),
        };
        let text = run_powershell(&script, &env)?;
        let subject = text.lines().last().unwrap_or_default().trim().to_owned();
        Ok(Some(subject))
    }

    fn self_signed(&self, subject: &str, dir: &Path) -> Result<SelfSigned, String> {
        let key_file = dir.join("self-signed.txt");
        let pfx = dir.join("publisher.pfx");
        let cer = dir.join(CERTIFICATE);
        if key_file.is_file() {
            let text = fs::read_to_string(&key_file)
                .map_err(|e| format!("{}: {e}", key_file.display()))?;
            let key = read_key(&text, subject, pfx, cer)?;
            return Ok(key);
        }
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let password = random_hex();
        let script = format!(
            "$ErrorActionPreference = 'Stop'\n\
             $c = New-SelfSignedCertificate -Type Custom -Subject '{subject}' -KeyUsage DigitalSignature -KeyAlgorithm RSA -KeyLength 2048 -HashAlgorithm SHA256 -CertStoreLocation 'Cert:\\CurrentUser\\My' -NotAfter (Get-Date).AddYears(10) -TextExtension @('2.5.29.37={{text}}1.3.6.1.5.5.7.3.3', '2.5.29.19={{text}}')\n\
             try {{\n\
             $pw = ConvertTo-SecureString -String '{password}' -Force -AsPlainText\n\
             Export-PfxCertificate -Cert $c -FilePath '{pfx}' -Password $pw | Out-Null\n\
             Export-Certificate -Cert $c -FilePath '{cer}' -Type CERT | Out-Null\n\
             }} finally {{ Remove-Item -LiteralPath ('Cert:\\CurrentUser\\My\\' + $c.Thumbprint) -ErrorAction SilentlyContinue }}\n\
             Write-Output $c.Thumbprint\n",
            pfx = pfx.display(),
            cer = cer.display(),
        );
        let text = run_powershell(&script, &[])
            .map_err(|e| format!("cannot make the self-signed publisher {subject}: {e}"))?;
        let thumbprint = text.lines().last().unwrap_or_default().trim().to_owned();
        let key = SelfSigned {
            subject: subject.to_owned(),
            pfx,
            password,
            cer,
            thumbprint,
        };
        fs::write(
            &key_file,
            format!(
                "subject={}\nthumbprint={}\npassword={}\n",
                key.subject, key.thumbprint, key.password
            ),
        )
        .map_err(|e| format!("{}: {e}", key_file.display()))?;
        Ok(key)
    }
}

/// runs `script` in PowerShell with `env` set for it, and returns its output.
/// the script goes in as base64, so no quoting reaches the command line.
fn run_powershell(script: &str, env: &[(String, String)]) -> Result<String, String> {
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand"])
        .arg(base64_utf16(script))
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .output()
        .map_err(|e| format!("cannot run powershell: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// reads the `self-signed.txt` a project keeps, for `subject` only.
fn read_key(text: &str, subject: &str, pfx: PathBuf, cer: PathBuf) -> Result<SelfSigned, String> {
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
            .map(str::to_owned)
            .ok_or_else(|| format!("the explorer menu key file has no {name}"))
    };
    let found = field("subject")?;
    if found != subject {
        return Err(format!(
            "the project's self-signed publisher is {found}, not {subject}; delete .kago/explorer to make one for {subject}"
        ));
    }
    Ok(SelfSigned {
        subject: found,
        pfx,
        password: field("password")?,
        cer,
        thumbprint: field("thumbprint")?,
    })
}

/// 32 hex digits from the process's random hash seeds: a password for a
/// project's own key, kept in `.kago` and never shown.
fn random_hex() -> String {
    use std::fmt::Write as _;
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for _ in 0..2 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        let _ = write!(out, "{:016x}", hasher.finish());
    }
    out
}

/// the base64 of `text` as UTF-16LE, what `powershell -EncodedCommand` takes.
fn base64_utf16(text: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::install::{Scope, Selection, resolve};
    use crate::manifest::{Context, Manifest};

    const APP: &str = "package dev.eira.aurea\n  name Aurea\n  version 1.4.0\n  publisher Eira\n  scope user\n\nlicense LICENSE.txt accept\n\ncomponent core Aurea required\n  app main-executable\n    to {app}/bin\n    windows x86_64 dist/windows-x86_64/aurea.exe\n\n";

    /// a fake toolchain: writes what the real tools would, and records the
    /// manifest it was asked to pack.
    #[derive(Default)]
    struct Fake {
        packed: RefCell<Vec<String>>,
        signed_by: RefCell<Vec<String>>,
        /// the subject the `sign` key's certificate has, when it can be read.
        subject: Option<String>,
    }

    impl Toolchain for Fake {
        fn library(&self, _: Target) -> Result<PathBuf, String> {
            let path = std::env::temp_dir().join(format!("kago-fake-{}.dll", std::process::id()));
            fs::write(&path, b"MZ fake dll").map_err(|e| e.to_string())?;
            Ok(path)
        }

        fn pack(&self, dir: &Path, out: &Path) -> Result<(), String> {
            let text =
                fs::read_to_string(dir.join("AppxManifest.xml")).map_err(|e| e.to_string())?;
            self.packed.borrow_mut().push(text.clone());
            fs::write(out, text).map_err(|e| e.to_string())
        }

        fn sign(&self, _: &Path, signing: &Signing, _: &str) -> Result<(), String> {
            let who = match signing {
                Signing::Kagofile { .. } => "kagofile".to_owned(),
                Signing::SelfSigned(key) => key.subject.clone(),
            };
            self.signed_by.borrow_mut().push(who);
            Ok(())
        }

        fn key_subject(&self, _: &Sign, _: &Path) -> Result<Option<String>, String> {
            Ok(self.subject.clone())
        }

        fn self_signed(&self, subject: &str, dir: &Path) -> Result<SelfSigned, String> {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            let cer = dir.join(CERTIFICATE);
            fs::write(&cer, b"der").map_err(|e| e.to_string())?;
            Ok(SelfSigned {
                subject: subject.to_owned(),
                pfx: dir.join("publisher.pfx"),
                password: "pw".to_owned(),
                cer,
                thumbprint: "00112233445566778899aabbccddeeff00112233".to_owned(),
            })
        }
    }

    fn plan_for(dir: &Path, src: &str) -> InstallPlan {
        let m = Manifest::parse("Kagofile", src).0.expect("parses");
        let target: Target = "windows-x86_64".parse().unwrap();
        let r = resolve(&m, &Context::target(target), Selection::defaults(&m))
            .0
            .expect("resolves");
        InstallPlan::build(&m, &r, target, Scope::User, dir)
            .0
            .expect("plans")
    }

    fn payload(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kago-pack-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("dist/windows-x86_64")).unwrap();
        fs::write(dir.join("dist/windows-x86_64/aurea.exe"), b"MZ fake").unwrap();
        dir
    }

    #[test]
    fn a_self_signed_menu_puts_its_files_before_the_trust_and_the_entry() {
        let dir = payload("self");
        let src = format!(
            "{APP}component menu \"Open menu\"\n  explorer menu \"Open with Aurea\"\n    run {{app}}\\bin\\aurea.exe \"%1\"\n    on folders background\n"
        );
        let mut plan = plan_for(&dir, &src);
        let work = dir.join("work");
        let fake = Fake::default();
        attach(&mut plan, &dir, &work, None, &fake).expect("attaches");
        let kinds: Vec<&str> = plan.operations.iter().map(Operation::kind).collect();
        let trust = kinds
            .iter()
            .position(|k| *k == "trust-publisher")
            .expect("trust");
        assert_eq!(
            kinds[trust - 4..],
            [
                "install-file",
                "install-file",
                "install-file",
                "install-file",
                "trust-publisher",
                "explorer-menu",
                "register-application"
            ],
            "{kinds:?}"
        );
        let Operation::TrustPublisher { thumbprint, .. } = plan
            .operations
            .iter()
            .find(|op| matches!(op, Operation::TrustPublisher { .. }))
            .unwrap()
        else {
            unreachable!()
        };
        assert_eq!(thumbprint, "00112233445566778899aabbccddeeff00112233");
        let menu_choice = plan
            .choices
            .iter()
            .find(|c| c.id == "menu")
            .expect("the menu component");
        assert_eq!(
            menu_choice.operations.len(),
            6,
            "its files and steps {menu_choice:?}"
        );
        assert_eq!(fake.signed_by.borrow().as_slice(), ["CN=Eira"]);
        let packed = fake.packed.borrow();
        assert!(
            packed[0].contains(r#"Path="explorer-menu\kago_explorer.dll""#),
            "{}",
            packed[0]
        );
        assert!(
            packed[0].contains(r#"Executable="bin\aurea.exe""#),
            "{}",
            packed[0]
        );
        assert!(
            packed[0].contains(
                r#"<Identity Name="dev.eira.aurea" Publisher="CN=Eira" Version="1.4.0.0""#
            )
        );
    }

    #[test]
    fn a_sign_key_for_another_publisher_is_refused_before_packing() {
        let dir = payload("subject");
        let src = format!(
            "{APP}sign\n  certificate 1A2B3C4D\nexplorer menu \"Open with Aurea\"\n  run {{app}}/bin/aurea.exe \"%1\"\n  on files\n"
        );
        let mut plan = plan_for(&dir, &src);
        let fake = Fake {
            subject: Some("CN=Someone Else".to_owned()),
            ..Fake::default()
        };
        let err = attach(
            &mut plan,
            &dir,
            &dir.join("work"),
            Some(&plan_sign(&src)),
            &fake,
        )
        .expect_err("refused");
        assert!(
            err.contains("CN=Someone Else") && err.contains("CN=Eira"),
            "{err}"
        );
        assert!(fake.packed.borrow().is_empty(), "nothing packed");
    }

    #[test]
    fn a_signed_menu_has_no_trust_step_and_no_certificate_file() {
        let dir = payload("signed");
        let src = format!(
            "{APP}sign\n  certificate 1A2B3C4D\nexplorer menu \"Open with Aurea\"\n  run {{app}}/bin/aurea.exe \"%1\"\n  on files\n"
        );
        let mut plan = plan_for(&dir, &src);
        let sign = plan_sign(&src);
        let fake = Fake::default();
        attach(&mut plan, &dir, &dir.join("work"), Some(&sign), &fake).expect("attaches");
        assert!(
            !plan
                .operations
                .iter()
                .any(|op| matches!(op, Operation::TrustPublisher { .. }))
        );
        assert!(!plan.operations.iter().any(|op| matches!(op, Operation::InstallFile { target, .. } if target.to_string().ends_with("publisher.cer"))));
        assert_eq!(fake.signed_by.borrow().as_slice(), ["kagofile"]);
    }

    fn plan_sign(src: &str) -> Sign {
        Manifest::parse("Kagofile", src)
            .0
            .expect("parses")
            .sign
            .expect("a sign block")
    }

    #[test]
    fn a_project_key_for_another_publisher_is_refused_not_reused() {
        let dir = std::env::temp_dir().join(format!("kago-key-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("self-signed.txt"),
            "subject=CN=Someone\nthumbprint=00112233445566778899aabbccddeeff00112233\npassword=pw\n",
        )
        .unwrap();
        let err = Tools
            .self_signed("CN=Eira", &dir)
            .expect_err("another publisher");
        assert!(
            err.contains("CN=Someone") && err.contains("CN=Eira"),
            "{err}"
        );
        let same = Tools
            .self_signed("CN=Someone", &dir)
            .expect("the same publisher is reused");
        assert_eq!(same.thumbprint, "00112233445566778899aabbccddeeff00112233");
    }

    #[test]
    fn powershell_gets_the_script_as_utf16_base64() {
        assert_eq!(base64_utf16("A"), "QQA=");
        assert_eq!(base64_utf16("AB"), "QQBCAA==");
        assert_eq!(base64_utf16("ABC"), "QQBCAEMA");
    }
}
