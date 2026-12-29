//! The author's other projects, from the apex-code API:
//! <https://github.com/zoosewu/apex-code/blob/main/docs/API.md>.

use crate::Result;
use serde_json::Value;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const PROJECTS_URL: &str = "https://zoosewu.github.io/apex-code/api/v1/projects.json";
/// The portfolio with every project, behind "See all".
pub const ALL_PROJECTS_URL: &str = "https://zoosewu.github.io/apex-code/";
/// This project's id in the API, left out of the list.
pub const SELF_ID: &str = "z-overlay";
/// The languages the API has texts and covers in.
const LOCALES: [&str; 2] = ["zh-TW", "en"];
/// How old the cached list may get before it is loaded again.
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const LIST_FILE_NAME: &str = "projects.json";

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub name: String,
    pub tagline: String,
    pub repo: String,
    /// The small cover image, if there is one.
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
                cover: Some(text(&project["thumbnail"]["src"])).filter(|src| !src.is_empty()),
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

/// The project list and covers as last loaded, kept in a folder of their own
/// so the About page has something to show at once, even offline.
#[derive(Clone)]
pub struct ProjectCache {
    dir: PathBuf,
}

impl ProjectCache {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The projects in `locale`, however old, or `None` without a usable cache.
    pub fn projects(&self, locale: &str) -> Option<Vec<Project>> {
        parse_projects(&self.list()?, locale).ok()
    }

    /// The cover last loaded from `url`.
    pub fn cover(&self, url: &str) -> Option<Vec<u8>> {
        std::fs::read(self.cover_path(url)).ok()
    }

    /// Whether the list is missing, unusable or more than a day old.
    pub fn is_stale(&self) -> bool {
        let age = std::fs::metadata(self.dir.join(LIST_FILE_NAME))
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok());
        age.is_none_or(|age| age > MAX_AGE) || self.projects("en").is_none()
    }

    /// Whether a cover shown in `locale` has yet to be loaded.
    pub fn lacks_covers(&self, locale: &str) -> bool {
        self.missing_covers(locale).next().is_some()
    }

    /// Replaces the list with what `fetch` returns, if that is a project list.
    pub fn update_list(&self, fetch: impl Fn(&str) -> Result<Vec<u8>>) -> Result<()> {
        // Kept as the API sent it, so another language needs no new request.
        let json = String::from_utf8(fetch(PROJECTS_URL)?)?;
        parse_projects(&json, "en")?;
        self.store(&self.dir.join(LIST_FILE_NAME), json.as_bytes())
    }

    /// Loads the covers `locale` still lacks, and drops those no longer listed.
    /// One that fails is left for the next time.
    pub fn update_covers(&self, locale: &str, fetch: impl Fn(&str) -> Result<Vec<u8>>) {
        for url in self.missing_covers(locale) {
            if let Ok(data) = fetch(&url)
                && image::load_from_memory(&data).is_ok()
            {
                let _ = self.store(&self.cover_path(&url), &data);
            }
        }
        self.drop_old_covers();
    }

    fn list(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join(LIST_FILE_NAME)).ok()
    }

    fn missing_covers(&self, locale: &str) -> impl Iterator<Item = String> {
        self.projects(locale)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|project| project.cover)
            .filter(|url| !self.cover_path(url).exists())
    }

    fn drop_old_covers(&self) {
        let listed: HashSet<PathBuf> = LOCALES
            .iter()
            .filter_map(|locale| self.projects(locale))
            .flatten()
            .filter_map(|project| Some(self.cover_path(&project.cover?)))
            .collect();
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for path in files.flatten().map(|file| file.path()) {
            if path.extension().is_some_and(|extension| extension == "jpg")
                && !listed.contains(&path)
            {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// Named after the whole URL: a changed image has a new one.
    fn cover_path(&self, url: &str) -> PathBuf {
        let mut hasher = DefaultHasher::new();
        url.hash(&mut hasher);
        self.dir.join(format!("{:016x}.jpg", hasher.finish()))
    }

    /// Writes beside `path` first, so a crash never leaves half a file there.
    fn store(&self, path: &Path, data: &[u8]) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let new = path.with_extension("new");
        std::fs::write(&new, data)?;
        std::fs::rename(new, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::time::SystemTime;

    const JSON: &str = r#"{
        "apiVersion": "1.4.0",
        "future": true,
        "projects": [
            {"id": "z-overlay", "name": "z-overlay", "links": {"repo": "https://github.com/zoosewu/z-overlay"}},
            {"id": "zing", "name": "zing", "status": "brand-new-status",
             "platforms": ["windows", "browser", "fridge", "macos"],
             "tagline": {"zh-TW": "檔案總管", "en": "File explorer"},
             "links": {"repo": "https://github.com/zoosewu/zing"},
             "thumbnail": {"src": {"zh-TW": "https://x/zh.jpg?v=1", "en": "https://x/en.jpg?v=1"}},
             "screenshots": [{"src": {"zh-TW": "https://x/zh.png", "en": "https://x/en.png"}}]},
            {"id": "plain", "name": "plain", "tagline": {"en": "Only English"},
             "links": {"repo": "https://github.com/zoosewu/plain"}, "thumbnail": null,
             "screenshots": [{"src": {"en": "https://x/plain.png"}}]},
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
                    cover: Some("https://x/zh.jpg?v=1".into()),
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
        assert_eq!(english[0].cover.as_deref(), Some("https://x/en.jpg?v=1"));
        assert_eq!(english[0].platforms, "Windows · Browser · macOS");
    }

    #[test]
    fn a_broken_list_is_an_error() {
        assert!(parse_projects("not json", "en").is_err());
        assert!(parse_projects(r#"{"projects": 1}"#, "en").is_err());
    }

    struct TestCache(ProjectCache);

    impl TestCache {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("z-overlay-projects-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(ProjectCache::new(dir))
        }

        fn age(&self, age: Duration) {
            std::fs::File::options()
                .write(true)
                .open(self.0.dir.join(LIST_FILE_NAME))
                .unwrap()
                .set_modified(SystemTime::now() - age)
                .unwrap();
        }
    }

    impl Drop for TestCache {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.dir);
        }
    }

    fn offline(_: &str) -> Result<Vec<u8>> {
        Err("offline".into())
    }

    fn online(url: &str) -> Result<Vec<u8>> {
        if url == PROJECTS_URL {
            return Ok(JSON.into());
        }
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(8, 5).write_to(&mut jpeg, image::ImageFormat::Jpeg)?;
        Ok(jpeg.into_inner())
    }

    #[test]
    fn a_stale_cache_is_still_shown_offline() {
        let test = TestCache::new("stale");
        let cache = &test.0;
        cache.update_list(online).unwrap();
        cache.update_covers("en", online);
        assert!(!cache.is_stale());
        test.age(MAX_AGE * 30);
        assert!(cache.is_stale());

        assert!(cache.update_list(offline).is_err());
        cache.update_covers("en", offline);
        let projects = cache.projects("en").unwrap();
        assert_eq!(projects, parse_projects(JSON, "en").unwrap());
        assert!(cache.cover(projects[0].cover.as_ref().unwrap()).is_some());

        cache.update_list(online).unwrap();
        assert!(!cache.is_stale());
    }

    #[test]
    fn without_a_cache_there_is_nothing_to_show_offline() {
        let test = TestCache::new("empty");
        let cache = &test.0;
        assert!(cache.is_stale());
        assert!(cache.update_list(offline).is_err());
        cache.update_covers("en", offline);
        assert_eq!(cache.projects("en"), None);
        assert!(cache.is_stale());
    }

    #[test]
    fn only_a_project_list_replaces_the_cache() {
        let test = TestCache::new("broken");
        let cache = &test.0;
        cache.update_list(online).unwrap();
        assert!(cache.update_list(|_| Ok("<html>".into())).is_err());
        assert_eq!(cache.projects("en").unwrap().len(), 2);

        // A damaged file counts as no cache, however new it is.
        std::fs::write(cache.dir.join(LIST_FILE_NAME), "{").unwrap();
        assert!(cache.is_stale());
    }

    #[test]
    fn covers_are_loaded_once_per_url() {
        let test = TestCache::new("covers");
        let cache = &test.0;
        let asked = RefCell::new(Vec::new());
        let counting = |url: &str| {
            asked.borrow_mut().push(url.to_string());
            online(url)
        };
        cache.update_list(online).unwrap();
        assert!(cache.lacks_covers("en"));
        cache.update_covers("en", |_| Ok("not an image".into()));
        assert!(cache.lacks_covers("en"));
        cache.update_covers("en", counting);
        cache.update_covers("en", counting);
        assert!(!cache.lacks_covers("en"));
        assert_eq!(*asked.borrow(), ["https://x/en.jpg?v=1"]);

        // Another language keeps the first one's covers.
        cache.update_covers("zh-TW", online);
        assert!(!cache.lacks_covers("en"));

        // A changed image has a new URL; the old file goes.
        let changed = JSON.replace("?v=1", "?v=2");
        cache.update_list(|_| Ok(changed.clone().into())).unwrap();
        assert!(cache.lacks_covers("en"));
        cache.update_covers("en", online);
        assert!(cache.cover("https://x/en.jpg?v=2").is_some());
        assert!(cache.cover("https://x/en.jpg?v=1").is_none());
    }
}
