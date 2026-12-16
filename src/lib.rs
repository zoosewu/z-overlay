pub mod groups;
pub mod hierarchy;
pub mod net;
pub mod placement;
pub mod projects;
pub mod render;
pub mod settings;
pub mod system;
pub mod update;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Whether every whitespace-separated term of `query` appears, ignoring case, in
/// at least one of `fields`. An empty query matches everything.
pub fn matches_search(query: &str, fields: &[&str]) -> bool {
    let fields: Vec<String> = fields.iter().map(|field| field.to_lowercase()).collect();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|term| fields.iter().any(|field| field.contains(term)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_every_term_in_any_field() {
        let fields = ["Google Chrome", "chrome.exe"];
        assert!(matches_search("", &fields));
        assert!(matches_search("  ", &fields));
        assert!(matches_search("CHROME", &fields));
        assert!(matches_search("goo .exe", &fields));
        assert!(!matches_search("google firefox", &fields));
        assert!(matches_search("遊戲", &["我的遊戲", "game.exe"]));
    }
}
