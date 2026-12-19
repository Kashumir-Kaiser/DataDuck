//! Single Windows path components, including when tested on another platform.
#[cfg(any(windows, test))]
use anyhow::{ensure, Context, Result};
#[cfg(any(windows, test))]
use std::path::Path;

pub fn valid_component(name: &str, suffix_units: usize) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    !name.is_empty()
        && !reserved
        && !name.ends_with([' ', '.'])
        && name.encode_utf16().count() + suffix_units <= 255
        && !name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
}

#[cfg(any(windows, test))]
pub fn html_name(entered: &str, automatic: &str) -> Result<String> {
    let name = if entered.is_empty() {
        automatic
    } else {
        entered
    };
    ensure!(valid_component(name, 0), "Enter a valid Windows filename.");
    let mut name = name.to_string();
    if !name.to_ascii_lowercase().ends_with(".html") {
        name.push_str(".html");
    }
    ensure!(
        name.len() > 5 && valid_component(&name, 0),
        "Enter a filename of at most 255 UTF-16 units including .html."
    );
    Ok(name)
}

#[cfg(any(windows, test))]
fn prefix_utf16(value: &str, mut units: usize) -> &str {
    for (offset, ch) in value.char_indices() {
        if ch.len_utf16() > units {
            return &value[..offset];
        }
        units -= ch.len_utf16();
    }
    value
}

#[cfg(any(windows, test))]
pub fn default_html(first: &Path, count: usize) -> String {
    let ending = if count == 1 {
        ".html".to_owned()
    } else {
        format!(" + {} more.html", count - 1)
    };
    let stem = first.file_stem().unwrap_or_default().to_string_lossy();
    format!("{}{ending}", prefix_utf16(&stem, 255 - ending.len()))
}

const MODEL_SUFFIX: &str = ".SemanticModel";

pub fn valid_project_name(name: &str) -> bool {
    valid_component(name, MODEL_SUFFIX.len())
}

#[cfg(any(windows, test))]
pub fn default_project(html: &Path) -> String {
    let stem = html.file_stem().unwrap_or_default().to_string_lossy();
    let stem = prefix_utf16(&stem, 255 - MODEL_SUFFIX.len() - "BI".len());
    format!("{stem}BI")
}

#[cfg(any(windows, test))]
pub fn default_clean(html: &Path) -> String {
    let stem = html.file_stem().unwrap_or_default().to_string_lossy();
    format!(
        "{}-cleaned",
        prefix_utf16(&stem, 255 - "-cleaned.xlsx".len())
    )
}

#[cfg(any(windows, test))]
pub fn check_available(dest: &Path) -> Result<()> {
    match std::fs::symlink_metadata(dest) {
        Ok(_) => anyhow::bail!("This name already exists. Choose another name."),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).context("Cannot check the output folder"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_names_and_windows_components() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let fresh = folder.path().join("hello.html");
        check_available(&fresh)?;
        std::fs::write(&fresh, "existing dashboard")?;
        assert!(check_available(&fresh).is_err());
        assert_eq!(default_html(Path::new("a/Jan.csv"), 3), "Jan + 2 more.html");
        assert_eq!(html_name("giá.2025.HTML", "")?, "giá.2025.HTML");
        assert_eq!(html_name("price.v2", "")?, "price.v2.html");
        assert_eq!(html_name("", "auto.html")?, "auto.html");
        for bad in [
            "con.txt",
            "COM¹",
            "LPT9.HTML",
            "name.",
            "path/a",
            "a:b",
            "nul",
            " .",
            "a?b",
            "foo ",
        ] {
            assert!(html_name(bad, "").is_err(), "{bad}");
        }
        let path = format!("{}.xlsx", "🦆".repeat(124));
        let name = default_html(Path::new(&path), 2);
        assert!(name.ends_with(" + 1 more.html") && name.encode_utf16().count() <= 255);
        Ok(())
    }
    #[test]
    fn generated_project_name_fits_longest_component() {
        assert_eq!(
            default_clean(Path::new("Sales.v2.html")),
            "Sales.v2-cleaned"
        );
        let name = default_clean(Path::new(&format!("{}.html", "🦆".repeat(125))));
        assert!(valid_component(&name, ".xlsx".len()));
        for (stem, expected) in [
            ("Prices.v2".to_string(), "Prices.v2BI".to_string()),
            ("a".repeat(240), format!("{}BI", "a".repeat(239))),
            (
                format!("{}🦆", "a".repeat(237)),
                format!("{}🦆BI", "a".repeat(237)),
            ),
            (
                format!("{}🦆", "a".repeat(238)),
                format!("{}BI", "a".repeat(238)),
            ),
        ] {
            let html = format!("{stem}.HTML");
            let project = default_project(Path::new(&html));
            assert_eq!(project, expected);
            assert!(valid_project_name(&project));
        }
        assert!(!valid_project_name(&"a".repeat(242)));
    }
}
