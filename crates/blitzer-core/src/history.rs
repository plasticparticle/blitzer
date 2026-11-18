//! Capture history: SQLite (WAL) with tags, optional OCR full-text index and
//! PNG thumbnails in the cache dir.

use crate::error::{Error, Result};
use crate::paths;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: i64,
    pub path: PathBuf,
    pub kind: String,
    pub created_at: i64,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub geometry: Option<crate::geometry::Rect>,
    pub monitor: Option<String>,
    pub app_class: Option<String>,
    pub title: Option<String>,
    pub sha256: Option<String>,
    pub thumb_path: Option<PathBuf>,
    pub blitz_path: Option<PathBuf>,
    pub tags: Vec<String>,
    pub ocr_text: Option<String>,
    pub exists: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NewEntry {
    pub path: PathBuf,
    pub kind: String,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub geometry: Option<crate::geometry::Rect>,
    pub monitor: Option<String>,
    pub app_class: Option<String>,
    pub title: Option<String>,
    pub tags: Vec<String>,
}

pub struct HistoryDb {
    conn: Connection,
    thumbs: PathBuf,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS captures (
  id INTEGER PRIMARY KEY,
  path TEXT NOT NULL,
  kind TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  width INTEGER NOT NULL DEFAULT 0,
  height INTEGER NOT NULL DEFAULT 0,
  duration_ms INTEGER NOT NULL DEFAULT 0,
  geometry TEXT,
  monitor TEXT,
  app_class TEXT,
  title TEXT,
  sha256 TEXT,
  thumb_path TEXT,
  blitz_path TEXT
);
CREATE INDEX IF NOT EXISTS captures_created ON captures(created_at DESC);
CREATE TABLE IF NOT EXISTS tags (
  capture_id INTEGER NOT NULL REFERENCES captures(id) ON DELETE CASCADE,
  tag TEXT NOT NULL,
  UNIQUE(capture_id, tag)
);
CREATE TABLE IF NOT EXISTS ocr (
  capture_id INTEGER PRIMARY KEY REFERENCES captures(id) ON DELETE CASCADE,
  lang TEXT,
  text TEXT NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS search_fts USING fts5(capture_id UNINDEXED, title, app_class, tags, ocr);
"#;

impl HistoryDb {
    pub fn open_default() -> Result<Self> {
        Self::open(&paths::history_db(), &paths::thumbs_dir())
    }

    pub fn open(db: &Path, thumbs: &Path) -> Result<Self> {
        if let Some(p) = db.parent() {
            paths::ensure_dir(p)?;
        }
        let conn = Connection::open(db)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        conn.execute_batch(SCHEMA)?;
        // Titles and OCR text of screenshots: the owner's eyes only. SQLite
        // gives the -wal and -shm files the database's mode.
        {
            use std::os::unix::fs::PermissionsExt;
            for suffix in ["", "-wal", "-shm"] {
                let mut name = db.as_os_str().to_owned();
                name.push(suffix);
                let _ = std::fs::set_permissions(Path::new(&name), std::fs::Permissions::from_mode(0o600));
            }
        }
        Ok(HistoryDb { conn, thumbs: thumbs.to_path_buf() })
    }

    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(HistoryDb { conn, thumbs: std::env::temp_dir().join("blitzer-thumbs-test") })
    }

    pub fn add(&self, e: &NewEntry, make_thumb: bool, thumb_size: u32) -> Result<i64> {
        let sha = file_sha256(&e.path).ok();
        let created = chrono::Local::now().timestamp();
        self.conn.execute(
            "INSERT INTO captures(path,kind,created_at,width,height,duration_ms,geometry,monitor,app_class,title,sha256) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![e.path.to_string_lossy(), e.kind, created, e.width, e.height, e.duration_ms as i64, e.geometry.map(|g| g.to_slurp()), e.monitor, e.app_class, e.title, sha],
        )?;
        let id = self.conn.last_insert_rowid();
        for t in &e.tags {
            self.conn.execute("INSERT OR IGNORE INTO tags(capture_id, tag) VALUES(?1, ?2)", params![id, t])?;
        }
        if make_thumb && e.kind == "image" {
            if let Ok(tp) = self.make_thumb(id, &e.path, thumb_size) {
                self.conn.execute("UPDATE captures SET thumb_path=?1 WHERE id=?2", params![tp.to_string_lossy(), id])?;
            }
        }
        self.reindex(id)?;
        Ok(id)
    }

    fn make_thumb(&self, id: i64, src: &Path, size: u32) -> Result<PathBuf> {
        paths::ensure_dir(&self.thumbs)?;
        let img = image::open(src).map_err(|e| anyhow::anyhow!("thumb: {e}"))?;
        let t = img.thumbnail(size, size);
        let out = self.thumbs.join(format!("{id}.png"));
        t.save_with_format(&out, image::ImageFormat::Png).map_err(|e| anyhow::anyhow!("thumb write: {e}"))?;
        Ok(out)
    }

    fn reindex(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM search_fts WHERE capture_id=?1", params![id])?;
        let (title, app): (Option<String>, Option<String>) = self.conn.query_row("SELECT title, app_class FROM captures WHERE id=?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let tags = self.tags_of(id)?.join(" ");
        let ocr: Option<String> = self.conn.query_row("SELECT text FROM ocr WHERE capture_id=?1", params![id], |r| r.get(0)).optional()?;
        self.conn.execute(
            "INSERT INTO search_fts(capture_id, title, app_class, tags, ocr) VALUES(?1,?2,?3,?4,?5)",
            params![id, title.unwrap_or_default(), app.unwrap_or_default(), tags, ocr.unwrap_or_default()],
        )?;
        Ok(())
    }

    fn tags_of(&self, id: i64) -> Result<Vec<String>> {
        let mut st = self.conn.prepare("SELECT tag FROM tags WHERE capture_id=?1 ORDER BY tag")?;
        let v = st.query_map(params![id], |r| r.get(0))?.collect::<std::result::Result<Vec<String>, _>>()?;
        Ok(v)
    }

    fn row_to_entry(&self, r: &rusqlite::Row) -> rusqlite::Result<Entry> {
        let path: String = r.get("path")?;
        let path = PathBuf::from(path);
        let geometry: Option<String> = r.get("geometry")?;
        Ok(Entry {
            id: r.get("id")?,
            exists: path.exists(),
            path,
            kind: r.get("kind")?,
            created_at: r.get("created_at")?,
            width: r.get::<_, i64>("width")? as u32,
            height: r.get::<_, i64>("height")? as u32,
            duration_ms: r.get::<_, i64>("duration_ms")? as u64,
            geometry: geometry.and_then(|g| g.parse().ok()),
            monitor: r.get("monitor")?,
            app_class: r.get("app_class")?,
            title: r.get("title")?,
            sha256: r.get("sha256")?,
            thumb_path: r.get::<_, Option<String>>("thumb_path")?.map(PathBuf::from),
            blitz_path: r.get::<_, Option<String>>("blitz_path")?.map(PathBuf::from),
            tags: vec![],
            ocr_text: None,
        })
    }

    fn fill(&self, mut e: Entry) -> Result<Entry> {
        e.tags = self.tags_of(e.id)?;
        e.ocr_text = self.conn.query_row("SELECT text FROM ocr WHERE capture_id=?1", params![e.id], |r| r.get(0)).optional()?;
        Ok(e)
    }

    pub fn list(&self, limit: u32) -> Result<Vec<Entry>> {
        let mut st = self.conn.prepare("SELECT * FROM captures ORDER BY created_at DESC, id DESC LIMIT ?1")?;
        let rows = st.query_map(params![limit], |r| self.row_to_entry(r))?.collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(|e| self.fill(e)).collect()
    }

    pub fn last(&self) -> Result<Option<Entry>> {
        Ok(self.list(1)?.into_iter().next())
    }

    pub fn get(&self, id: i64) -> Result<Option<Entry>> {
        let e = self.conn.query_row("SELECT * FROM captures WHERE id=?1", params![id], |r| self.row_to_entry(r)).optional()?;
        e.map(|e| self.fill(e)).transpose()
    }

    /// FTS5 search over title, app class, tags and OCR text. Falls back to a
    /// LIKE on the path for plain words.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<Entry>> {
        let q = fts_quote(query);
        let mut st = self.conn.prepare(
            "SELECT c.* FROM captures c JOIN search_fts f ON f.capture_id = c.id WHERE search_fts MATCH ?1
             UNION SELECT * FROM captures WHERE path LIKE ?2 ORDER BY created_at DESC LIMIT ?3",
        )?;
        let rows = st.query_map(params![q, format!("%{query}%"), limit], |r| self.row_to_entry(r))?.collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(|e| self.fill(e)).collect()
    }

    pub fn tag(&self, id: i64, tag: &str) -> Result<()> {
        self.conn.execute("INSERT OR IGNORE INTO tags(capture_id, tag) VALUES(?1, ?2)", params![id, tag])?;
        self.reindex(id)
    }

    pub fn untag(&self, id: i64, tag: &str) -> Result<()> {
        self.conn.execute("DELETE FROM tags WHERE capture_id=?1 AND tag=?2", params![id, tag])?;
        self.reindex(id)
    }

    pub fn set_ocr(&self, id: i64, lang: &str, text: &str) -> Result<()> {
        self.conn.execute("INSERT INTO ocr(capture_id, lang, text) VALUES(?1,?2,?3) ON CONFLICT(capture_id) DO UPDATE SET lang=excluded.lang, text=excluded.text", params![id, lang, text])?;
        self.reindex(id)
    }

    pub fn set_blitz(&self, id: i64, blitz: &Path) -> Result<()> {
        self.conn.execute("UPDATE captures SET blitz_path=?1 WHERE id=?2", params![blitz.to_string_lossy(), id])?;
        Ok(())
    }

    /// Removes the row (and thumbnail); optionally the file itself.
    pub fn remove(&self, id: i64, delete_file: bool) -> Result<bool> {
        let Some(e) = self.get(id)? else { return Ok(false) };
        if let Some(t) = &e.thumb_path {
            let _ = std::fs::remove_file(t);
        }
        if delete_file {
            let _ = std::fs::remove_file(&e.path);
            if let Some(b) = &e.blitz_path {
                let _ = std::fs::remove_file(b);
            }
        }
        self.conn.execute("DELETE FROM search_fts WHERE capture_id=?1", params![id])?;
        self.conn.execute("DELETE FROM captures WHERE id=?1", params![id])?;
        Ok(true)
    }

    /// Drops the oldest rows beyond `max` (files are kept).
    pub fn prune(&self, max: u32) -> Result<usize> {
        let ids: Vec<i64> = {
            let mut st = self.conn.prepare("SELECT id FROM captures ORDER BY created_at DESC, id DESC LIMIT -1 OFFSET ?1")?;
            let v: Vec<i64> = st.query_map(params![max], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            v
        };
        for id in &ids {
            self.remove(*id, false)?;
        }
        Ok(ids.len())
    }

    pub fn find_by_path(&self, path: &Path) -> Result<Option<Entry>> {
        let e = self.conn.query_row("SELECT * FROM captures WHERE path=?1 ORDER BY id DESC LIMIT 1", params![path.to_string_lossy()], |r| self.row_to_entry(r)).optional()?;
        e.map(|e| self.fill(e)).transpose()
    }
}

fn fts_quote(q: &str) -> String {
    q.split_whitespace().map(|w| format!("\"{}\"", w.replace('"', "\"\""))).collect::<Vec<_>>().join(" ")
}

pub fn file_sha256(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let data = std::fs::read(path).map_err(|e| Error::io(path, e))?;
    Ok(hex::encode(Sha256::digest(&data)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_database_is_private_to_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        // An existing database from before this was enforced is tightened too.
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _db = HistoryDb::open(&path, &dir.path().join("thumbs")).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    #[test]
    fn add_list_search_tag_remove() {
        let db = HistoryDb::in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("screenshot-2026-01-01_00-00-00.png");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255])).save(&p).unwrap();
        let id = db
            .add(
                &NewEntry {
                    path: p.clone(),
                    kind: "image".into(),
                    width: 4,
                    height: 4,
                    app_class: Some("foot".into()),
                    title: Some("Terminal".into()),
                    tags: vec!["work".into()],
                    ..Default::default()
                },
                false,
                64,
            )
            .unwrap();
        assert_eq!(db.list(10).unwrap().len(), 1);
        assert_eq!(db.search("terminal", 10).unwrap()[0].id, id);
        assert_eq!(db.search("work", 10).unwrap().len(), 1);
        db.set_ocr(id, "eng", "hello secret token").unwrap();
        assert_eq!(db.search("secret", 10).unwrap().len(), 1);
        db.tag(id, "extra").unwrap();
        assert_eq!(db.get(id).unwrap().unwrap().tags, vec!["extra", "work"]);
        assert!(db.remove(id, false).unwrap());
        assert!(db.list(10).unwrap().is_empty());
        assert!(p.exists());
    }
}
