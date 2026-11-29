//! Single Windows path components, including when tested on another platform.
#[cfg(any(windows, test))]
use crate::discovery::Input;
#[cfg(any(windows, test))]
use anyhow::{ensure, Context, Result};
#[cfg(any(windows, test))]
use std::path::{Path, PathBuf};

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
pub fn defaults(files: &[Input]) -> Result<(String, PathBuf)> {
    let first = files
        .iter()
        .min_by(|a, b| {
            a.path
                .file_name()
                .cmp(&b.path.file_name())
                .then(a.path.cmp(&b.path))
        })
        .context("Choose at least one input file.")?;
    let ending = if files.len() == 1 {
        ".html".to_owned()
    } else {
        format!(" + {} more.html", files.len() - 1)
    };
    let stem = first.path.file_stem().unwrap_or_default().to_string_lossy();
    let mut available = 255 - ending.len();
    let stem: String = stem
        .chars()
        .take_while(|c| {
            if c.len_utf16() > available {
                return false;
            }
            available -= c.len_utf16();
            true
        })
        .collect();
    Ok((format!("{stem}{ending}"), crate::parent(&first.path).into()))
}

#[cfg(windows)]
pub fn preview(files: &[Input]) -> Vec<String> {
    files
        .iter()
        .take(3)
        .map(|f| crate::basename(&f.path))
        .collect()
}

#[cfg(any(windows, test))]
pub fn available(folder: &Path, name: &str) -> Result<PathBuf> {
    let dest = folder.join(name);
    match std::fs::symlink_metadata(&dest) {
        Ok(_) => anyhow::bail!("This name already exists. Choose another name."),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(dest),
        Err(e) => Err(e).context("Cannot check the output folder"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_names_and_windows_components() -> Result<()> {
        let mut inputs: Vec<_> = ["z/Jan.csv", "a/Jan.csv", "a/Mar.tsv"]
            .iter()
            .map(|p| Input {
                path: p.into(),
                label: String::new(),
            })
            .collect();
        let folder = tempfile::tempdir()?;
        let fresh = available(folder.path(), "hello.html")?;
        std::fs::write(&fresh, "existing dashboard")?;
        assert!(available(folder.path(), "hello.html").is_err());
        let expected = ("Jan + 2 more.html".to_owned(), PathBuf::from("a"));
        assert_eq!(defaults(&inputs)?, expected);
        inputs.reverse();
        assert_eq!(defaults(&inputs)?, expected);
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
        let path = PathBuf::from(format!("{}.xlsx", "🦆".repeat(124)));
        let inputs = vec![
            Input {
                path: path.clone(),
                label: String::new(),
            },
            Input {
                path,
                label: String::new(),
            },
        ];
        let name = defaults(&inputs)?.0;
        assert!(name.ends_with(" + 1 more.html") && name.encode_utf16().count() <= 255);
        Ok(())
    }
}
