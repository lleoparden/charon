//! Epic Games games, read from the launcher's install manifests (read-only).

use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub name: String,
    pub path: PathBuf,
    /// Epic lists it as not fully installed (an update or repair is pending).
    pub incomplete: bool,
}

#[derive(Deserialize)]
struct Item {
    #[serde(rename = "DisplayName", default)]
    display_name: String,
    #[serde(rename = "InstallLocation", default)]
    install_location: String,
    #[serde(rename = "AppName", default)]
    app_name: String,
    #[serde(rename = "MainGameAppName", default)]
    main_game_app_name: String,
    #[serde(rename = "bIsIncompleteInstall", default)]
    incomplete: bool,
}

/// `%ProgramData%\Epic\EpicGamesLauncher\Data\Manifests`
pub fn manifests_dir() -> PathBuf {
    let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join(r"Epic\EpicGamesLauncher\Data\Manifests")
}

fn read_items(dir: &Path) -> Vec<Item> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("item")))
        .filter_map(|p| fs::read(p).ok())
        .filter_map(|b| {
            let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b);
            serde_json::from_slice::<Item>(b).ok()
        })
        .collect()
}

/// Games from `Manifests\*.item` and `Manifests\Pending\*.item`, one per install
/// folder (add-ons that share a folder with their game are folded into it).
/// Only folders that exist on disk are returned.
pub fn list_games(manifests: &Path) -> Vec<Game> {
    let mut by_path: BTreeMap<String, (bool, Game)> = BTreeMap::new();
    let items = read_items(manifests).into_iter().map(|i| (i, false)).chain(read_items(&manifests.join("Pending")).into_iter().map(|i| (i, true)));
    for (item, pending) in items {
        if item.install_location.is_empty() {
            continue;
        }
        let path = PathBuf::from(item.install_location.trim_end_matches(['\\', '/']).replace('/', "\\"));
        let is_main = item.main_game_app_name.is_empty() || item.main_game_app_name == item.app_name;
        let game = Game { name: item.display_name, path, incomplete: item.incomplete || pending };
        let key = game.path.to_string_lossy().to_lowercase();
        match by_path.get(&key) {
            Some((true, _)) if !is_main => {}
            _ => {
                by_path.insert(key, (is_main, game));
            }
        }
    }
    by_path.into_values().map(|(_, g)| g).filter(|g| g.path.is_dir()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(dir: &Path, file: &str, name: &str, app: &str, main: &str, loc: &Path, incomplete: bool) {
        let json = serde_json::json!({
            "FormatVersion": 0,
            "bIsIncompleteInstall": incomplete,
            "DisplayName": name,
            "InstallLocation": loc.to_string_lossy(),
            "AppName": app,
            "MainGameAppName": main,
        });
        fs::create_dir_all(dir).unwrap();
        // Epic writes UTF-8; a BOM must not break parsing.
        let mut bytes = b"\xEF\xBB\xBF".to_vec();
        bytes.extend(serde_json::to_vec(&json).unwrap());
        fs::write(dir.join(file), bytes).unwrap();
    }

    #[test]
    fn reads_installed_and_pending_and_folds_addons() {
        let t = tempfile::tempdir().unwrap();
        let m = t.path().join("Manifests");
        let game_a = t.path().join("Games/GameA");
        let game_b = t.path().join("Games/GameB");
        fs::create_dir_all(&game_a).unwrap();
        fs::create_dir_all(&game_b).unwrap();
        item(&m, "1.item", "Game A", "GameA", "GameA", &game_a, false);
        // Same shape as the real Fortnite case: game + add-on, both only in Pending.
        item(&m.join("Pending"), "2.item", "Game B Content", "addon1", "GameB", &game_b, true);
        item(&m.join("Pending"), "3.item", "Game B", "GameB", "GameB", &game_b, true);
        item(&m, "4.item", "Gone", "Gone", "Gone", &t.path().join("Games/Missing"), false);
        fs::write(m.join("junk.item"), b"not json").unwrap();

        let games = list_games(&m);
        assert_eq!(games.len(), 2, "{games:?}");
        let a = games.iter().find(|g| g.path == game_a).unwrap();
        assert_eq!((a.name.as_str(), a.incomplete), ("Game A", false));
        let b = games.iter().find(|g| g.path == game_b).unwrap();
        assert_eq!((b.name.as_str(), b.incomplete), ("Game B", true));
    }

    #[test]
    fn missing_dir_is_empty() {
        assert!(list_games(Path::new(r"Z:\nope")).is_empty());
    }
}
