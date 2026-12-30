//! `explorer menu`: one entry in the top-level right-click menu of Windows
//! 11's Explorer, the one that is not under "Show more options". the entry
//! starts a program of the package with the clicked item.

use super::path::SemanticPath;
use super::policy::keywords;
use super::selector::Selector;
use crate::diagnostic::Location;

keywords! {
    /// what a right-click entry shows on: `files` for any file, `folders`
    /// for a folder, `background` for the empty space inside a folder.
    MenuItem { Files => "files", Folders => "folders", Background => "background" }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplorerMenu {
    /// the entry's text, like `Open with Ligase`.
    pub title: String,
    /// the program to start, an installed file like `{app}/ligase.exe`.
    pub program: SemanticPath,
    /// the program's arguments; `%1` stands for the clicked item.
    pub arguments: Vec<String>,
    /// an installed `.ico` for the entry; the program's own icon when none.
    pub icon: Option<SemanticPath>,
    /// where the entry shows, without repeats, in the order written.
    pub on: Vec<MenuItem>,
    pub component: Option<String>,
    pub when: Selector,
    pub at: Location,
}

/// checks an entry's title: text Explorer shows as it is.
///
/// # Errors
///
/// on an empty title, a title past 255 characters, or control characters.
pub fn check_title(title: &str) -> Result<(), String> {
    if title.trim().is_empty() {
        return Err("the menu entry needs a title".to_owned());
    }
    if title.chars().any(char::is_control) {
        return Err(format!("`{title}` has a control character in it"));
    }
    if title.chars().count() > 255 {
        return Err("the menu entry's title is longer than 255 characters".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_need_text_explorer_can_show() {
        assert!(check_title("Open with Ligase").is_ok());
        assert!(check_title("  ").is_err());
        assert!(check_title("Open\twith").is_err());
        assert!(check_title(&"x".repeat(256)).is_err());
    }

    #[test]
    fn menu_items_are_the_three_places_explorer_offers() {
        assert_eq!("files".parse::<MenuItem>(), Ok(MenuItem::Files));
        assert_eq!("background".parse::<MenuItem>(), Ok(MenuItem::Background));
        assert!("directory".parse::<MenuItem>().is_err());
    }
}
