//! the entry's settings file: plain `key=value` lines, so the dll reads it
//! without a parser of its own weight. the install writes it; it is still
//! read as untrusted, with a size cap.

/// the settings file, beside the dll.
pub const FILE_NAME: &str = "explorer-menu.cfg";

/// biggest settings file read.
pub const MAX_SIZE: usize = 16 * 1024;
/// most arguments kept.
const MAX_ARGS: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    /// the COM class Explorer asks for, as `xxxxxxxx-xxxx-...`, lower case.
    pub clsid: String,
    pub title: String,
    /// the program to start, a full path.
    pub program: String,
    /// `path,index` as Explorer takes it; empty for none.
    pub icon: String,
    /// arguments, `%1` standing for the clicked item.
    pub args: Vec<String>,
}

impl Config {
    /// reads the lines; unknown keys are skipped, so an older dll reads a
    /// newer file.
    ///
    /// # Errors
    ///
    /// says what is missing when there is no clsid, title or program, or
    /// when the text is past [`MAX_SIZE`].
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.len() > MAX_SIZE {
            return Err("the settings file is too big".to_owned());
        }
        let mut out = Self::default();
        for line in text.lines() {
            let line = line.trim_start_matches('\u{feff}').trim_end_matches('\r');
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "clsid" => out.clsid = value.trim().trim_matches(['{', '}']).to_ascii_lowercase(),
                "title" => value.trim().clone_into(&mut out.title),
                "program" => value.trim().clone_into(&mut out.program),
                "icon" => value.trim().clone_into(&mut out.icon),
                "arg" if out.args.len() < MAX_ARGS => out.args.push(value.to_owned()),
                _ => {}
            }
        }
        for (name, value) in [
            ("clsid", &out.clsid),
            ("title", &out.title),
            ("program", &out.program),
        ] {
            if value.is_empty() {
                return Err(format!("the settings file has no {name}"));
            }
        }
        Ok(out)
    }

    /// the lines for [`Self::parse`], as the install writes them.
    pub fn to_text(&self) -> String {
        let mut text = format!(
            "clsid={}\ntitle={}\nprogram={}\nicon={}\n",
            self.clsid, self.title, self.program, self.icon
        );
        for arg in &self.args {
            text.push_str("arg=");
            text.push_str(arg);
            text.push('\n');
        }
        text
    }

    /// the arguments for one clicked item: `%1` becomes its path. with no
    /// `arg` lines the path is the only argument.
    pub fn args_for(&self, item: &str) -> Vec<String> {
        if self.args.is_empty() {
            return vec![item.to_owned()];
        }
        self.args.iter().map(|a| a.replace("%1", item)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "clsid={6A1F6B13-3B82-48A1-9E06-7BB0A6D0BFFD}\r\ntitle=Open with Ligase\r\nprogram=C:\\Apps\\ligase.exe\r\nicon=C:\\Apps\\ligase.exe,0\r\narg=--new-window\r\narg=%1\r\nlater=key\r\n";

    #[test]
    fn crlf_braces_and_unknown_keys_are_taken_in_stride() {
        let config = Config::parse(SAMPLE).expect("reads");
        assert_eq!(config.clsid, "6a1f6b13-3b82-48a1-9e06-7bb0a6d0bffd");
        assert_eq!(config.program, "C:\\Apps\\ligase.exe");
        assert_eq!(config.args, ["--new-window", "%1"]);
        assert_eq!(Config::parse(&config.to_text()), Ok(config), "round trips");
    }

    #[test]
    fn the_clicked_item_fills_percent_one_or_is_the_only_argument() {
        let mut config = Config::parse(SAMPLE).expect("reads");
        assert_eq!(
            config.args_for("D:\\work dir"),
            ["--new-window", "D:\\work dir"]
        );
        config.args.clear();
        assert_eq!(config.args_for("D:\\w"), ["D:\\w"]);
    }

    #[test]
    fn missing_keys_and_huge_files_are_refused() {
        let err = Config::parse("title=x\nprogram=y\n").expect_err("no clsid");
        assert!(err.contains("clsid"), "{err}");
        assert!(Config::parse(&"x".repeat(MAX_SIZE + 1)).is_err());
        assert!(Config::parse("").is_err());
    }
}
