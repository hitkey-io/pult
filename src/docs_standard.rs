//! The documentation standard (`assets/docs-standard.md`) as code: its settings file, path patterns, page front
//! matter, the generated index and the checks on the form of pages. Pure: files come in as text, nothing is read
//! from disk here.

use std::collections::{BTreeMap, BTreeSet};

/// The version of the standard this Pult knows (`standard = …` in `docs/.docs.toml`).
pub const VERSION: u32 = 1;

/// The text sessions of a documented project are told to follow.
pub const TEXT: &str = include_str!("../assets/docs-standard.md");

pub const SETTINGS_FILE: &str = "docs/.docs.toml";
pub const INDEX_FILE: &str = "docs/README.md";
pub const README_LIMIT: usize = 100;

/// First line of an index Pult generates. An index without it was written by a person and is left alone.
pub const INDEX_MARK: &str = "<!-- This index is generated from the front matter of the pages. -->";

const DEFAULT_IGNORE: [&str; 6] = ["target/**", "node_modules/**", "vendor/**", "**/*.lock", "**/tests/**", ".github/**"];

pub fn default_settings() -> String {
    let ignore = DEFAULT_IGNORE.iter().map(|pattern| format!("\"{pattern}\"")).collect::<Vec<_>>().join(", ");
    format!("standard = {VERSION}\nignore = [{ignore}]\n")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub standard: u32,
    pub ignore: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { standard: VERSION, ignore: DEFAULT_IGNORE.iter().map(|pattern| pattern.to_string()).collect() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsError {
    /// The line (1-based) that can't be read.
    Syntax(usize),
    /// The repository follows a newer standard than this Pult knows.
    Newer(u32),
}

/// The small part of TOML the settings file uses: `standard = N` and `ignore = ["…", …]`, comments, an array over
/// several lines.
pub fn parse_settings(text: &str) -> Result<Settings, SettingsError> {
    let mut settings = Settings::default();
    let mut lines = text.lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let line = strip_comment(line).trim().to_string();
        if line.is_empty() {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or(SettingsError::Syntax(index + 1))?;
        match key.trim() {
            "standard" => settings.standard = value.trim().parse().map_err(|_| SettingsError::Syntax(index + 1))?,
            "ignore" => {
                let mut value = value.trim().to_string();
                while !value.ends_with(']') {
                    let (_, next) = lines.next().ok_or(SettingsError::Syntax(index + 1))?;
                    value.push_str(strip_comment(next).trim());
                }
                let inner = value.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')).ok_or(SettingsError::Syntax(index + 1))?;
                settings.ignore = list_items(inner).ok_or(SettingsError::Syntax(index + 1))?;
            }
            _ => return Err(SettingsError::Syntax(index + 1)),
        }
    }
    if settings.standard > VERSION {
        return Err(SettingsError::Newer(settings.standard));
    }
    Ok(settings)
}

fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    for (index, char) in line.char_indices() {
        match char {
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..index],
            _ => {}
        }
    }
    line
}

/// `"a", "b",` → `[a, b]`; every item quoted.
fn list_items(inner: &str) -> Option<Vec<String>> {
    inner
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| item.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')).map(str::to_string))
        .collect()
}

// ───────────────────────────── path patterns ─────────────────────────────

/// `**` — any number of folders (none too), `*` — anything within a name, `?` — one character. A pattern ending
/// in `/` means everything under that folder.
pub fn matches(pattern: &str, path: &str) -> bool {
    let pattern = pattern.trim_start_matches("./");
    let owned;
    let pattern = if pattern.ends_with('/') {
        owned = format!("{pattern}**");
        &owned
    } else {
        pattern
    };
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    segments(&pattern, &path)
}

fn segments(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => {
            if rest.is_empty() {
                !path.is_empty()
            } else {
                (0..=path.len()).any(|skip| segments(rest, &path[skip..]))
            }
        }
        Some((first, rest)) => path.split_first().is_some_and(|(name, tail)| name_matches(first.as_bytes(), name.as_bytes()) && segments(rest, tail)),
    }
}

fn name_matches(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len()).any(|skip| name_matches(rest, &name[skip..])),
        Some((b'?', rest)) => name.split_first().is_some_and(|(_, tail)| name_matches(rest, tail)),
        Some((char, rest)) => name.split_first().is_some_and(|(first, tail)| first == char && name_matches(rest, tail)),
    }
}

/// Whether a changed file is one the documentation has to follow: not documentation itself, not Pult's or Claude's
/// own folders, not ignored by the repository's settings.
pub fn is_source(path: &str, settings: &Settings) -> bool {
    let top = path.split('/').next().unwrap_or(path);
    let documentation = path.starts_with("docs/") || path == "README.md" || path == "CHANGELOG.md" || top.starts_with("LICENSE");
    !documentation && !matches!(top, ".pult" | ".claude") && !settings.ignore.iter().any(|pattern| matches(pattern, path))
}

/// Whether a file under `docs/` is a page with front matter.
pub fn is_page(path: &str) -> bool {
    path.starts_with("docs/") && path.ends_with(".md") && path != INDEX_FILE && !path.starts_with("docs/images/")
}

// ───────────────────────────── pages ─────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub title: String,
    pub kind: String,
    pub summary: String,
    pub covers: Vec<String>,
}

const KINDS: [(&str, &str, &str); 4] = [
    ("how-to", "how-to", "How-to guides"),
    ("reference", "reference", "Reference"),
    ("explanation", "explanation", "Explanation"),
    ("tutorial", "tutorials", "Tutorials"),
];

fn unquote(value: &str) -> String {
    let value = value.trim();
    let value = value.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')).unwrap_or(value);
    value.strip_prefix('\'').and_then(|rest| rest.strip_suffix('\'')).unwrap_or(value).to_string()
}

/// A trailing `# comment` of a front matter line (only after a space: `#` may be part of a value).
fn without_note(value: &str) -> &str {
    value.split_once(" #").map_or(value, |(value, _)| value).trim()
}

/// The front matter and the text after it. `None` — the page doesn't start with front matter.
pub fn parse_page(text: &str) -> Option<(Page, &str)> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    let (header, body) = (&rest[..end], &rest[end + 4..]);
    let mut page = Page::default();
    let mut in_covers = false;
    for line in header.lines() {
        if let Some(item) = line.trim_start().strip_prefix("- ") {
            if in_covers {
                page.covers.push(unquote(without_note(item)));
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = without_note(value.trim());
        in_covers = key.trim() == "covers" && value.is_empty();
        match key.trim() {
            "title" => page.title = unquote(value),
            "kind" => page.kind = unquote(value),
            "summary" => page.summary = unquote(value),
            "covers" => {
                if let Some(inner) = value.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
                    page.covers = inner.split(',').map(unquote).filter(|item| !item.is_empty()).collect();
                }
            }
            _ => {}
        }
    }
    Some((page, body))
}

/// Headings of level one outside code blocks.
fn titles(body: &str) -> Vec<&str> {
    prose(body).filter_map(|line| line.strip_prefix("# ")).map(str::trim).collect()
}

/// The lines outside fenced code blocks.
fn prose(text: &str) -> impl Iterator<Item = &str> {
    let mut fenced = false;
    text.lines().filter(move |line| {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
            return false;
        }
        !fenced
    })
}

/// Relative targets of links and pictures: Markdown `](…)` and HTML `src="…"`, `srcset="…"`, `href="…"`.
pub fn relative_links(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in prose(text) {
        // Inline code is not a link.
        let line: String = line.split('`').step_by(2).collect();
        for (open, close) in [("](", ')'), ("src=\"", '"'), ("srcset=\"", '"'), ("href=\"", '"')] {
            for part in line.split(open).skip(1) {
                let Some(end) = part.find(close) else { continue };
                let target = part[..end].trim();
                let target = target.strip_prefix('<').and_then(|rest| rest.strip_suffix('>')).unwrap_or_else(|| target.split_whitespace().next().unwrap_or(""));
                let target = target.split(['#', '?']).next().unwrap_or("");
                let external = target.contains("://") || target.starts_with("mailto:") || target.starts_with("data:") || target.starts_with('/');
                if !target.is_empty() && !external {
                    found.push(target.to_string());
                }
            }
        }
    }
    found
}

/// A link of the file `from` as a path from the repository's top. `None` — it leaves the repository.
pub fn resolve(from: &str, link: &str) -> Option<String> {
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for part in link.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    Some(parts.join("/"))
}

// ───────────────────────────── checks of the form ─────────────────────────────

/// What is wrong with a page's form (the checks C3–C6 of the standard).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fault {
    NoFrontMatter,
    NoField(&'static str),
    /// `kind` is unknown or doesn't match the page's folder.
    Kind(String),
    /// `title` is not the only level-one heading.
    Title,
    BrokenLink(String),
    ReadmeLong(usize),
    ReadmeNoDocs,
    /// A `covers` pattern that matches no file.
    CoversNothing(String),
}

impl Fault {
    /// For the session (English, like everything about the documentation).
    pub fn describe(&self) -> String {
        match self {
            Fault::NoFrontMatter => "the page has no front matter".into(),
            Fault::NoField(field) => format!("front matter has no `{field}`"),
            Fault::Kind(kind) => format!("`kind: {kind}` is unknown or doesn't match the folder"),
            Fault::Title => "`title` must be the only level-one heading".into(),
            Fault::BrokenLink(link) => format!("the link `{link}` leads nowhere"),
            Fault::ReadmeLong(lines) => format!("{lines} lines, at most {README_LIMIT}"),
            Fault::ReadmeNoDocs => format!("no link to {INDEX_FILE}"),
            Fault::CoversNothing(pattern) => format!("`covers: {pattern}` matches no file"),
        }
    }
}

/// Check the form of `README.md` and everything under `docs/`. `files` — every file of the repository,
/// `texts` — the contents of the Markdown ones among `README.md` and `docs/`.
pub fn check_form(files: &BTreeSet<String>, texts: &BTreeMap<String, String>) -> Vec<(String, Fault)> {
    let exists = |target: &str| {
        files.contains(target) || files.range(format!("{target}/")..).next().is_some_and(|file| file.starts_with(&format!("{target}/")))
    };
    let mut faults = Vec::new();
    for (path, text) in texts {
        if is_page(path) {
            match parse_page(text) {
                None => faults.push((path.clone(), Fault::NoFrontMatter)),
                Some((page, body)) => {
                    for (field, value) in [("title", &page.title), ("kind", &page.kind), ("summary", &page.summary)] {
                        if value.is_empty() {
                            faults.push((path.clone(), Fault::NoField(field)));
                        }
                    }
                    if !page.kind.is_empty() && !KINDS.iter().any(|(kind, folder, _)| *kind == page.kind && path.starts_with(&format!("docs/{folder}/"))) {
                        faults.push((path.clone(), Fault::Kind(page.kind.clone())));
                    }
                    if !page.title.is_empty() && titles(body) != [page.title.as_str()] {
                        faults.push((path.clone(), Fault::Title));
                    }
                    for pattern in &page.covers {
                        if !files.iter().any(|file| matches(pattern, file)) {
                            faults.push((path.clone(), Fault::CoversNothing(pattern.clone())));
                        }
                    }
                }
            }
        }
        for link in relative_links(text) {
            if !resolve(path, &link).is_some_and(|target| target.is_empty() || exists(&target)) {
                faults.push((path.clone(), Fault::BrokenLink(link)));
            }
        }
        if path == "README.md" {
            let lines = text.lines().count();
            if lines > README_LIMIT {
                faults.push((path.clone(), Fault::ReadmeLong(lines)));
            }
            if !relative_links(text).iter().any(|link| resolve(path, link).is_some_and(|target| target == INDEX_FILE || target == "docs")) {
                faults.push((path.clone(), Fault::ReadmeNoDocs));
            }
        }
    }
    faults.sort();
    faults.dedup();
    faults
}

/// `docs/README.md` from the pages' front matter, grouped by kind, each group in the order of titles.
pub fn index(texts: &BTreeMap<String, String>) -> String {
    let mut out = format!("{INDEX_MARK}\n\n# Documentation\n");
    let mut pages: Vec<(String, Page)> = texts
        .iter()
        .filter(|(path, _)| is_page(path))
        .filter_map(|(path, text)| parse_page(text).map(|(page, _)| (path.clone(), page)))
        .filter(|(_, page)| !page.title.is_empty())
        .collect();
    pages.sort_by(|a, b| a.1.title.to_lowercase().cmp(&b.1.title.to_lowercase()).then_with(|| a.0.cmp(&b.0)));
    let mut any = false;
    for (kind, _, heading) in KINDS {
        let group: Vec<&(String, Page)> = pages.iter().filter(|(_, page)| page.kind == kind).collect();
        if group.is_empty() {
            continue;
        }
        any = true;
        out.push_str(&format!("\n## {heading}\n\n"));
        for (path, page) in group {
            let summary = if page.summary.is_empty() { String::new() } else { format!(" — {}", page.summary) };
            out.push_str(&format!("- [{}]({}){summary}\n", page.title, path.trim_start_matches("docs/")));
        }
    }
    if !any {
        out.push_str("\nThere are no pages yet.\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(entries: &[(&str, &str)]) -> (BTreeSet<String>, BTreeMap<String, String>) {
        let files = entries.iter().map(|(path, _)| path.to_string()).collect();
        let texts = entries.iter().filter(|(path, _)| path.ends_with(".md")).map(|(path, text)| (path.to_string(), text.to_string())).collect();
        (files, texts)
    }

    const PAGE: &str = "---\ntitle: Sync\nkind: explanation        # how it works\nsummary: How sync works.\ncovers:\n  - src/sync.rs\n  - server/**\n---\n\n# Sync\n\n```sh\n# not a heading\n```\nSee [the index](../README.md) and `[not a link](nowhere.md)`.\n";

    #[test]
    fn patterns_match_folders_and_names() {
        assert!(matches("src/sync.rs", "src/sync.rs"));
        assert!(matches("server/**", "server/a/b.go"));
        assert!(!matches("server/**", "server"));
        assert!(matches("server/", "server/main.go"));
        assert!(matches("**/*.lock", "Cargo.lock"));
        assert!(matches("**/*.lock", "a/b/yarn.lock"));
        assert!(matches("**/tests/**", "tests/a.rs"));
        assert!(matches("src/*.rs", "src/a.rs"));
        assert!(!matches("src/*.rs", "src/a/b.rs"));
        assert!(matches("src/?.rs", "src/a.rs"));
    }

    #[test]
    fn documentation_and_ignored_files_are_not_sources() {
        let settings = Settings::default();
        for path in ["docs/reference/a.md", "README.md", "CHANGELOG.md", "LICENSE-MIT", ".pult/ideas.md", ".claude/rules/a.md", "Cargo.lock", "tests/a.rs", "target/x"] {
            assert!(!is_source(path, &settings), "{path}");
        }
        for path in ["src/main.rs", "Cargo.toml", "server/README.md", "scripts/dmg.sh"] {
            assert!(is_source(path, &settings), "{path}");
        }
    }

    #[test]
    fn the_settings_file_is_read() {
        assert_eq!(parse_settings(&default_settings()), Ok(Settings::default()));
        let text = "# ours\nstandard = 1\nignore = [\n  \"dist/**\", # build\n  \"*.min.js\",\n]\n";
        assert_eq!(parse_settings(text).unwrap().ignore, ["dist/**", "*.min.js"]);
        assert_eq!(parse_settings("standard = 1\nignore = [\"a\"\n"), Err(SettingsError::Syntax(2)));
        assert_eq!(parse_settings("standard = 2\n"), Err(SettingsError::Newer(2)));
        assert_eq!(parse_settings("colour = 1\n"), Err(SettingsError::Syntax(1)));
    }

    #[test]
    fn front_matter_is_read_with_both_kinds_of_lists() {
        let (page, body) = parse_page(PAGE).unwrap();
        assert_eq!(page, Page { title: "Sync".into(), kind: "explanation".into(), summary: "How sync works.".into(), covers: vec!["src/sync.rs".into(), "server/**".into()] });
        assert!(body.contains("# Sync"));
        assert_eq!(parse_page("---\ntitle: \"A: b\"\ncovers: [x, \"y/**\"]\n---\n").unwrap().0.covers, ["x", "y/**"]);
        assert!(parse_page("# No front matter\n").is_none());
    }

    #[test]
    fn a_page_in_good_form_passes() {
        let (files, texts) = tree(&[
            ("docs/explanation/sync.md", PAGE),
            ("docs/README.md", "- [Sync](explanation/sync.md)\n"),
            ("src/sync.rs", ""),
            ("server/main.go", ""),
            ("README.md", "# A\n\n[Docs](docs/README.md) <img src=\"assets/a.png\">\n"),
            ("assets/a.png", ""),
        ]);
        assert_eq!(check_form(&files, &texts), []);
    }

    #[test]
    fn faults_of_form_are_found() {
        let long = "line\n".repeat(101);
        let (files, texts) = tree(&[
            ("docs/reference/sync.md", PAGE),
            ("docs/how-to/bare.md", "# Bare\n"),
            ("README.md", &long),
        ]);
        let faults = check_form(&files, &texts);
        let has = |path: &str, fault: Fault| faults.contains(&(path.to_string(), fault));
        assert!(has("docs/reference/sync.md", Fault::Kind("explanation".into())), "{faults:?}");
        assert!(has("docs/reference/sync.md", Fault::CoversNothing("src/sync.rs".into())));
        assert!(has("docs/reference/sync.md", Fault::BrokenLink("../README.md".into())));
        assert!(has("docs/how-to/bare.md", Fault::NoFrontMatter));
        assert!(has("README.md", Fault::ReadmeLong(101)));
        assert!(has("README.md", Fault::ReadmeNoDocs));
    }

    #[test]
    fn the_index_lists_pages_by_kind() {
        let (_, texts) = tree(&[("docs/explanation/sync.md", PAGE), ("docs/README.md", "old")]);
        let index = index(&texts);
        assert!(index.starts_with(INDEX_MARK));
        assert!(index.contains("## Explanation\n\n- [Sync](explanation/sync.md) — How sync works."), "{index}");
        assert!(self::index(&BTreeMap::new()).contains("no pages yet"));
    }
}
