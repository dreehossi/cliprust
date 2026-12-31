use directories::ProjectDirs;
use rusqlite::{params, Connection, Result};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipKind {
    Text,
    Code,
    Image,
}

impl ClipKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Code => "code",
            Self::Image => "image",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "code" => Self::Code,
            "image" => Self::Image,
            _ => Self::Text,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipEntry {
    pub id: i64,
    pub kind: ClipKind,
    pub content: String,
    pub image_blob: Option<Vec<u8>>,
    pub hash: String,
    pub favorite: bool,
    pub created_at: i64,
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn default_db_path() -> PathBuf {
        if let Some(dirs) = ProjectDirs::from("org", "cliprust", "ClipRust") {
            let _ = std::fs::create_dir_all(dirs.data_dir());
            return dirs.data_dir().join("history.sqlite3");
        }
        PathBuf::from("cliprust.sqlite3")
    }

    pub fn open_default() -> Result<Self> {
        let path = Self::default_db_path();
        Self::open(path.to_string_lossy().as_ref())
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.init()?;
        Ok(store)
    }

    pub fn open(path: &str) -> Result<Self> {
        let conn = Connection::open(path)?;
        let store = Self { conn };
        store.init()?;
        Ok(store)
    }

    fn init(&self) -> Result<()> {
        self.conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS entries (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 kind TEXT NOT NULL,
                 content TEXT NOT NULL,
                 image_blob BLOB,
                 hash TEXT NOT NULL UNIQUE,
                 favorite INTEGER NOT NULL DEFAULT 0,
                 created_at INTEGER NOT NULL DEFAULT (unixepoch())
             );
             CREATE VIRTUAL TABLE IF NOT EXISTS entries_fts USING fts5(
                 content,
                 content='entries',
                 content_rowid='id'
             );
             CREATE TRIGGER IF NOT EXISTS entries_ai AFTER INSERT ON entries BEGIN
                 INSERT INTO entries_fts(rowid, content) VALUES (new.id, new.content);
             END;
             CREATE TRIGGER IF NOT EXISTS entries_ad AFTER DELETE ON entries BEGIN
                 INSERT INTO entries_fts(entries_fts, rowid, content) VALUES ('delete', old.id, old.content);
             END;
             CREATE TABLE IF NOT EXISTS settings (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             INSERT OR IGNORE INTO settings (key, value) VALUES ('paused', '0');
             INSERT OR IGNORE INTO settings (key, value) VALUES ('max_entries', '500');
             INSERT OR IGNORE INTO settings (key, value) VALUES ('hotkey', 'Control+Alt+V');",
        )
    }

    pub fn is_paused(&self) -> Result<bool> {
        let v: String = self.conn.query_row(
            "SELECT value FROM settings WHERE key = 'paused'",
            [],
            |r| r.get(0),
        )?;
        Ok(v == "1")
    }

    pub fn set_paused(&self, paused: bool) -> Result<()> {
        let v = if paused { "1" } else { "0" };
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES ('paused', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![v],
        )?;
        Ok(())
    }

    pub fn max_entries(&self) -> Result<usize> {
        let v: String = self.conn.query_row(
            "SELECT value FROM settings WHERE key = 'max_entries'",
            [],
            |r| r.get(0),
        )?;
        Ok(v.parse().unwrap_or(500))
    }

    pub fn set_max_entries(&self, max: usize) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES ('max_entries', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![max.to_string()],
        )?;
        self.trim_to_limit(max)
    }

    pub fn hotkey(&self) -> Result<String> {
        self.conn.query_row(
            "SELECT value FROM settings WHERE key = 'hotkey'",
            [],
            |r| r.get(0),
        )
    }

    pub fn set_hotkey(&self, hotkey: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES ('hotkey', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![hotkey],
        )?;
        Ok(())
    }

    pub fn insert_text(&self, text: &str) -> Result<bool> {
        if self.is_paused()? || text.trim().is_empty() {
            return Ok(false);
        }
        let kind = if looks_like_code(text) {
            ClipKind::Code
        } else {
            ClipKind::Text
        };
        let hash = blake3::hash(text.as_bytes()).to_hex().to_string();
        let changed = self.conn.execute(
            "INSERT OR IGNORE INTO entries (kind, content, hash) VALUES (?1, ?2, ?3)",
            params![kind.as_str(), text, hash],
        )?;
        if changed > 0 {
            let max = self.max_entries()?;
            self.trim_to_limit(max)?;
        }
        Ok(changed > 0)
    }

    pub fn insert_image_png(&self, png_bytes: &[u8], label: &str) -> Result<bool> {
        if self.is_paused()? || png_bytes.is_empty() {
            return Ok(false);
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"img:");
        hasher.update(png_bytes);
        let hash = hasher.finalize().to_hex().to_string();
        let changed = self.conn.execute(
            "INSERT OR IGNORE INTO entries (kind, content, image_blob, hash)
             VALUES ('image', ?1, ?2, ?3)",
            params![label, png_bytes, hash],
        )?;
        if changed > 0 {
            let max = self.max_entries()?;
            self.trim_to_limit(max)?;
        }
        Ok(changed > 0)
    }

    pub fn list_recent(&self, limit: usize) -> Result<Vec<ClipEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, content, image_blob, hash, favorite, created_at
             FROM entries
             ORDER BY favorite DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], Self::map_row)?;
        rows.collect()
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<ClipEntry>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self.list_recent(limit);
        }
        let fts_query = format!("\"{}\"*", trimmed.replace('"', ""));
        let mut stmt = self.conn.prepare(
            "SELECT e.id, e.kind, e.content, e.image_blob, e.hash, e.favorite, e.created_at
             FROM entries_fts f
             JOIN entries e ON e.id = f.rowid
             WHERE entries_fts MATCH ?1
             ORDER BY e.favorite DESC, e.id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![fts_query, limit as i64], Self::map_row)?;
        rows.collect()
    }

    pub fn toggle_favorite(&self, id: i64) -> Result<bool> {
        self.conn.execute(
            "UPDATE entries SET favorite = CASE WHEN favorite = 0 THEN 1 ELSE 0 END WHERE id = ?1",
            [id],
        )?;
        self.conn.query_row(
            "SELECT favorite != 0 FROM entries WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
    }

    pub fn clear_history(&self, keep_favorites: bool) -> Result<usize> {
        if keep_favorites {
            self.conn.execute("DELETE FROM entries WHERE favorite = 0", [])
        } else {
            self.conn.execute("DELETE FROM entries", [])
        }
    }

    fn trim_to_limit(&self, max: usize) -> Result<()> {
        self.conn.execute(
            "DELETE FROM entries
             WHERE favorite = 0
               AND id NOT IN (
                   SELECT id FROM entries ORDER BY id DESC LIMIT ?1
               )",
            [max as i64],
        )?;
        Ok(())
    }

    fn map_row(row: &rusqlite::Row<'_>) -> Result<ClipEntry> {
        let kind_str: String = row.get(1)?;
        Ok(ClipEntry {
            id: row.get(0)?,
            kind: ClipKind::from_str(&kind_str),
            content: row.get(2)?,
            image_blob: row.get(3)?,
            hash: row.get(4)?,
            favorite: row.get::<_, i64>(5)? != 0,
            created_at: row.get(6)?,
        })
    }
}

pub fn looks_like_code(text: &str) -> bool {
    let signals = [
        "fn ", "pub fn ", "impl ", "struct ", "enum ", "use ", "const ",
        "let ", "def ", "class ", "import ", "#include", "SELECT ", "FROM ",
        " => ", " -> ", "();", "{", "}",
    ];
    text.lines().count() >= 2 && signals.iter().any(|s| text.contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_search_favorite_and_trim() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.insert_text("olá mundo").unwrap());
        assert!(!store.insert_text("olá mundo").unwrap());
        assert!(store.insert_text("fn main() {\n    println!(\"hi\");\n}").unwrap());

        let found = store.search("println", 10).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, ClipKind::Code);

        let fav = store.toggle_favorite(found[0].id).unwrap();
        assert!(fav);

        store.set_max_entries(1).unwrap();
        let all = store.list_recent(10).unwrap();
        assert_eq!(all.len(), 2); // favorito mantém-se mesmo com limite 1
    }
}
