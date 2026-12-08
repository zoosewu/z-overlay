//! The author's other projects, from the apex-code API:
//! <https://github.com/zoosewu/apex-code/blob/main/docs/API.md>.

use crate::Result;
use serde_json::Value;

pub const PROJECTS_URL: &str = "https://zoosewu.github.io/apex-code/api/v1/projects.json";
/// The portfolio with every project, behind "See all".
pub const ALL_PROJECTS_URL: &str = "https://zoosewu.github.io/apex-code/";
/// This project's id in the API, left out of the list.
pub const SELF_ID: &str = "z-overlay";

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub name: String,
    pub tagline: String,
    pub repo: String,
    /// The first screenshot, if there is one.
    pub cover: Option<String>,
    /// Where it runs, such as "Windows · macOS"; empty when none is known.
    pub platforms: String,
}

/// The name the API asks for a `platforms` value, or `None` for one it has
/// added since.
fn platform_name(id: &str, locale: &str) -> Option<&'static str> {
    Some(match id {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        "browser" if locale == "zh-TW" => "瀏覽器",
        "browser" => "Browser",
        "vscode" => "VS Code",
        "docker" => "Docker",
        _ => return None,
    })
}

/// Reads the project list in `locale` (`zh-TW` or `en`), in the suggested
/// order, without this project. Fields and values it does not know are
/// ignored, as the API asks; a project without a name or repository is skipped.
pub fn parse_projects(json: &str, locale: &str) -> Result<Vec<Project>> {
    let root: Value = serde_json::from_str(json)?;
    let projects = root["projects"]
        .as_array()
        .ok_or("the project list has no projects")?;
    let text = |value: &Value| {
        value[locale]
            .as_str()
            .or_else(|| value["en"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    Ok(projects
        .iter()
        .filter(|project| project["id"].as_str() != Some(SELF_ID))
        .filter_map(|project| {
            Some(Project {
                name: project["name"].as_str()?.to_string(),
                tagline: text(&project["tagline"]),
                repo: project["links"]["repo"].as_str()?.to_string(),
                cover: Some(text(&project["screenshots"][0]["src"])).filter(|src| !src.is_empty()),
                platforms: project["platforms"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| platform_name(id.as_str()?, locale))
                    .collect::<Vec<_>>()
                    .join(" · "),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{
        "apiVersion": "1.4.0",
        "future": true,
        "projects": [
            {"id": "z-overlay", "name": "z-overlay", "links": {"repo": "https://github.com/zoosewu/z-overlay"}},
            {"id": "zing", "name": "zing", "status": "brand-new-status",
             "platforms": ["windows", "browser", "fridge", "macos"],
             "tagline": {"zh-TW": "檔案總管", "en": "File explorer"},
             "links": {"repo": "https://github.com/zoosewu/zing"},
             "screenshots": [{"src": {"zh-TW": "https://x/zh.png", "en": "https://x/en.png"}}]},
            {"id": "plain", "name": "plain", "tagline": {"en": "Only English"},
             "links": {"repo": "https://github.com/zoosewu/plain"}, "screenshots": []},
            {"id": "broken", "tagline": {"en": "No name"}, "links": {"repo": "https://x"}}
        ]
    }"#;

    #[test]
    fn lists_the_other_projects_in_order() {
        let projects = parse_projects(JSON, "zh-TW").unwrap();
        assert_eq!(
            projects,
            vec![
                Project {
                    name: "zing".into(),
                    tagline: "檔案總管".into(),
                    repo: "https://github.com/zoosewu/zing".into(),
                    cover: Some("https://x/zh.png".into()),
                    platforms: "Windows · 瀏覽器 · macOS".into(),
                },
                Project {
                    name: "plain".into(),
                    tagline: "Only English".into(),
                    repo: "https://github.com/zoosewu/plain".into(),
                    cover: None,
                    platforms: String::new(),
                },
            ]
        );
        let english = parse_projects(JSON, "en").unwrap();
        assert_eq!(english[0].tagline, "File explorer");
        assert_eq!(english[0].cover.as_deref(), Some("https://x/en.png"));
        assert_eq!(english[0].platforms, "Windows · Browser · macOS");
    }

    #[test]
    fn a_broken_list_is_an_error() {
        assert!(parse_projects("not json", "en").is_err());
        assert!(parse_projects(r#"{"projects": 1}"#, "en").is_err());
    }
}
