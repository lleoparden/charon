//! Charon's saved state: finished moves, plus the move in progress (a journal,
//! so a crash or power cut mid-move can be repaired on the next start).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Program,
    EpicGame,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct MoveRecord {
    pub name: String,
    pub kind: ItemKind,
    /// Where the app lived and where the junction now is.
    pub source: PathBuf,
    /// Where the files are now.
    pub dest: PathBuf,
    pub bytes: u64,
    /// Unix seconds.
    pub moved_at: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    MoveOut,
    MoveBack,
    /// Files move from `record.dest` to `new_dest`; the junction is re-pointed.
    Relocate,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Op {
    pub kind: OpKind,
    pub record: MoveRecord,
    #[serde(default)]
    pub new_dest: Option<PathBuf>,
}

#[derive(Serialize, Deserialize, Debug, Default, Clone)]
pub struct State {
    pub moves: Vec<MoveRecord>,
    pub in_progress: Option<Op>,
}

pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// `%ProgramData%\Charon\state.json`
    pub fn default_location() -> Self {
        let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        Self::new(base.join("Charon").join("state.json"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<State> {
        match fs::read(&self.path) {
            Ok(b) => serde_json::from_slice(&b).with_context(|| format!("{} is damaged", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", self.path.display())),
        }
    }

    /// Write to a temp file then rename, so a crash never leaves half a file.
    pub fn save(&self, s: &State) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let mut f = fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut f, &serde_json::to_vec_pretty(s)?)?;
        f.sync_all()?; // on disk before the rename, or a power cut can leave an empty journal
        drop(f);
        fs::rename(&tmp, &self.path).with_context(|| format!("cannot save {}", self.path.display()))
    }

    pub fn update(&self, f: impl FnOnce(&mut State)) -> Result<State> {
        let mut s = self.load()?;
        f(&mut s);
        self.save(&s)?;
        Ok(s)
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_empty_state_and_roundtrips() {
        let t = tempfile::tempdir().unwrap();
        let st = Store::new(t.path().join("sub/state.json"));
        assert!(st.load().unwrap().moves.is_empty());
        let rec = MoveRecord {
            name: "Foo".into(),
            kind: ItemKind::Program,
            source: r"C:\Program Files\Foo".into(),
            dest: r"E:\Charon\Program Files\Foo".into(),
            bytes: 5,
            moved_at: 1,
        };
        st.update(|s| s.moves.push(rec.clone())).unwrap();
        assert_eq!(st.load().unwrap().moves, vec![rec]);
    }
}
