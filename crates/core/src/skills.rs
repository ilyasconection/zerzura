//! The guide for the assistant, from the folder `skills` of the repository. A new file there is one more line in [`FILES`].
//!
//! Every client reaches it with the tool `zerzura_guide`. Clients that know resources or the Skills extension of MCP
//! get the same texts from here.

use serde_json::{Map, Value, json};

use crate::update::fingerprint;

/// The name of the Skills extension among the capabilities.
pub(crate) const EXTENSION: &str = "io.modelcontextprotocol/skills";
const NAME: &str = "zerzura";
const REFERENCES: &str = "references/";
const MARKDOWN: &str = "text/markdown";
const INVALID_PARAMS: i32 = -32602;
/// The texts only change with the program, so a client may keep them for an hour.
const FRESH_FOR_MS: u64 = 3_600_000;

pub struct File {
    /// Below `skills/zerzura`.
    pub path: &'static str,
    pub title: &'static str,
    pub text: &'static str,
}

macro_rules! file {
    ($path:literal, $title:literal) => {
        File { path: $path, title: $title, text: include_str!(concat!("../../../skills/zerzura/", $path)) }
    };
}

/// The main guide comes first.
pub const FILES: [File; 7] = [
    file!("SKILL.md", "Working on a Windows desktop"),
    file!("references/web.md", "Web pages"),
    file!("references/forms.md", "Forms"),
    file!("references/files.md", "Files, uploads and downloads"),
    file!("references/problems.md", "When something goes wrong"),
    file!("references/safety.md", "Safety"),
    file!("references/recipes.md", "Recipes"),
];

impl File {
    fn uri(&self) -> String {
        format!("skill://{NAME}/{}", self.path)
    }

    /// What `zerzura_guide` calls it. The main guide has no topic.
    pub fn topic(&self) -> Option<&'static str> {
        self.path.strip_prefix(REFERENCES)?.strip_suffix(".md")
    }

    fn resource(&self) -> Value {
        json!({ "uri": self.uri(), "name": self.path, "title": self.title, "mimeType": MARKDOWN, "size": self.text.len() })
    }

    /// Clients compare this with what they read.
    fn in_manifest(&self) -> Value {
        // Reading from memory cannot fail.
        let digest = fingerprint(self.text.as_bytes()).unwrap_or_default();
        json!({ "uri": self.uri(), "digest": format!("sha256:{digest}"), "size": self.text.len() })
    }
}

/// The front matter and what comes after it.
fn parts(text: &str) -> Option<(&str, &str)> {
    let (front, rest) = text.strip_prefix("---")?.split_once("\n---")?;
    Some((front, rest.split_once('\n')?.1))
}

/// Without a topic, the main guide.
pub fn text(topic: Option<&str>) -> Option<&'static str> {
    let file = FILES.iter().find(|file| file.topic() == topic)?;
    Some(parts(file.text).map_or(file.text, |(_, text)| text).trim())
}

/// One value of the front matter. Clients read it as YAML and compare, so whatever YAML could read in another way than
/// this does is refused. Text in double quotes is the same in JSON.
fn value(written: &str) -> Option<String> {
    if written.starts_with('"') {
        return serde_json::from_str(written).ok();
    }
    let is_special = written.starts_with(|c: char| c.is_ascii_punctuation()) || [": ", " #"].iter().any(|mark| written.contains(mark));
    let is_other = ["", "true", "false", "yes", "no", "on", "off", "null"].contains(&written.to_lowercase().as_str());
    let is_text = !is_special && !is_other && !written.ends_with(':') && !written.starts_with(|c: char| c.is_ascii_digit());
    is_text.then(|| written.to_owned())
}

fn front_matter(text: &str) -> Option<Map<String, Value>> {
    let lines = parts(text)?.0.lines().map(str::trim_end).filter(|line| !line.is_empty());
    lines
        .map(|line| {
            let (name, written) = line.split_once(": ")?;
            let is_name = name.starts_with(|c: char| c.is_ascii_lowercase()) && !name.contains(char::is_whitespace);
            is_name.then_some((name.to_owned(), value(written.trim())?.into()))
        })
        .collect()
}

fn skill() -> Value {
    json!({
        "uri": FILES[0].uri(),
        "frontmatter": front_matter(FILES[0].text).unwrap_or_default(),
        "resources": FILES.iter().map(File::in_manifest).collect::<Vec<_>>(),
    })
}

/// Answers what a client can ask about the guide. `None` for every other method.
pub(crate) fn answer(method: &str, params: &Value) -> Option<Result<Value, (i32, String)>> {
    let uri = params["uri"].as_str().unwrap_or_default();
    let unknown = |what: &str| (INVALID_PARAMS, format!("There is no {what} {uri:?} here."));
    let answer = match method {
        "resources/list" => Ok(json!({ "resources": FILES.iter().map(File::resource).collect::<Vec<_>>() })),
        "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
        "resources/read" => FILES
            .iter()
            .find(|file| file.uri() == uri)
            .map(|file| json!({ "contents": [{ "uri": uri, "mimeType": MARKDOWN, "text": file.text }] }))
            .ok_or_else(|| unknown("resource")),
        "skills/list" => Ok(json!({ "skills": [skill()] })),
        "skills/get" if uri == FILES[0].uri() => Ok(json!({ "skill": skill() })),
        "skills/get" => Err(unknown("skill")),
        _ => return None,
    };
    Some(answer.map(|mut result| {
        // Older clients leave out what they do not know.
        result["resultType"] = "complete".into();
        result["ttlMs"] = FRESH_FOR_MS.into();
        result["cacheScope"] = "public".into();
        result
    }))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::tools;

    fn files_in(folder: &Path, below: &str, found: &mut BTreeSet<String>) {
        for entry in fs::read_dir(folder).unwrap().map(Result::unwrap) {
            let name = format!("{below}{}", entry.file_name().to_str().unwrap());
            if entry.path().is_dir() {
                files_in(&entry.path(), &format!("{name}/"), found);
            } else {
                found.insert(name);
            }
        }
    }

    #[test]
    fn every_file_in_the_folder_is_in_the_list() {
        let mut found = BTreeSet::new();
        files_in(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills"), "", &mut found);
        let known: BTreeSet<String> = FILES.iter().map(|file| format!("{NAME}/{}", file.path)).collect();
        assert_eq!(found, known, "add new files to FILES in skills.rs");
        assert_eq!((FILES[0].path, FILES[0].topic()), ("SKILL.md", None));
        for file in &FILES[1..] {
            assert!(file.topic().is_some_and(|topic| !topic.is_empty()), "{} is not references/<topic>.md", file.path);
        }
    }

    #[test]
    fn the_front_matter_is_one_that_clients_accept() {
        let front =
            front_matter(FILES[0].text).expect("each line is `name: value`, with a value in double quotes when it has : or # in it");
        assert_eq!(front["name"], NAME, "it must be the name of the folder");
        let about = front["description"].as_str().unwrap();
        assert!((1..=1024).contains(&about.chars().count()), "{}", about.len());
        for file in &FILES[1..] {
            assert!(parts(file.text).is_none(), "{} needs no front matter", file.path);
        }
    }

    #[test]
    fn values_are_read_as_yaml_reads_them() {
        let read = |line: &str| front_matter(&format!("---\r\n{line}\r\n---\r\n\r\ntext")).map(|front| front["a"].clone());
        assert_eq!(read("a: some words, and more"), Some("some words, and more".into()));
        assert_eq!(read(r#"a: "one: \"two\" # three""#), Some(r#"one: "two" # three"#.into()));
        for unclear in ["a: one: two", "a: one # two", "a: >-", "a: [one]", "a: true", "a: 1.0", "a: 'one'", "a:", "  a: one", "a: \"one"] {
            assert_eq!(read(unclear), None, "{unclear}");
        }
        assert!(front_matter("# No front matter").is_none());
    }

    #[test]
    fn the_guide_only_names_tools_that_exist() {
        let groups = tools::all().into_iter().chain([tools::for_secrets()]);
        let known: BTreeSet<&str> = groups.flat_map(|group| group.tools).map(|tool| tool.name).collect();
        let starts = ["desktop_", "files_", "recipe_", "record_", "zerzura_", "ask_user", "fill_secret", "secret_list"];
        let named = |text: &str| -> Vec<String> {
            let words = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            words
                .filter(|word| starts.iter().any(|start| word.starts_with(start) && word.len() >= start.len()))
                .map(str::to_owned)
                .collect()
        };
        assert_eq!(named("Use `desktop_find`, not find_desktop_x or a desktop."), ["desktop_find"]);
        for file in &FILES {
            for name in named(file.text) {
                // A whole family, as in `desktop_*`.
                let is_family = name.ends_with('_') && known.iter().any(|tool| tool.starts_with(&name));
                assert!(is_family || known.contains(name.as_str()), "{} names {name}, which does not exist", file.path);
            }
        }
    }

    #[test]
    fn the_guide_only_leads_to_files_that_exist() {
        for file in &FILES {
            for path in file.text.split(REFERENCES).skip(1) {
                let name = path.split_inclusive(".md").next().unwrap();
                assert!(FILES.iter().any(|file| file.path == format!("{REFERENCES}{name}")), "{} leads to {name}", file.path);
            }
        }
    }

    #[test]
    fn the_manifest_fits_the_texts() {
        let of_abc = File { path: "references/abc.md", title: "", text: "abc" }.in_manifest();
        assert_eq!(of_abc["digest"], format!("sha256:{}", fingerprint(&b"abc"[..]).unwrap()));
        assert_eq!((&of_abc["size"], &of_abc["uri"]), (&json!(3), &json!("skill://zerzura/references/abc.md")));
    }
}
