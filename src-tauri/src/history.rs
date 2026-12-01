//! Histórico local das transcrições (SQLite na pasta de dados do app).

use std::path::Path;
use std::sync::Mutex;

use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;

pub struct History {
    db: Mutex<Connection>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: i64,
    /// Segundos desde 1970 (UTC).
    pub created_at: i64,
    pub text: String,
    pub app: String,
    pub model: String,
}

pub struct NewEntry<'a> {
    pub text: &'a str,
    /// Transcrição antes da revisão e dos ajustes, para comparar.
    pub raw: &'a str,
    pub app: &'a str,
    pub model: &'a str,
    pub duration_ms: u64,
}

impl History {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS entries (
                id INTEGER PRIMARY KEY,
                created_at INTEGER NOT NULL DEFAULT (unixepoch()),
                text TEXT NOT NULL,
                raw TEXT NOT NULL,
                app TEXT NOT NULL,
                model TEXT NOT NULL,
                duration_ms INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS entries_created ON entries (created_at DESC);
            CREATE TABLE IF NOT EXISTS corrections (
                from_text TEXT NOT NULL,
                to_text TEXT NOT NULL,
                hits INTEGER NOT NULL,
                last_seen INTEGER NOT NULL DEFAULT (unixepoch()),
                PRIMARY KEY (from_text, to_text)
            );",
        )?;
        Ok(Self { db: Mutex::new(db) })
    }

    pub fn add(&self, entry: NewEntry<'_>) -> Result<()> {
        self.db.lock().unwrap().execute(
            "INSERT INTO entries (text, raw, app, model, duration_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![entry.text, entry.raw, entry.app, entry.model, entry.duration_ms as i64],
        )?;
        Ok(())
    }

    /// Registra uma correção da pessoa e devolve quantas vezes ela já apareceu.
    pub fn count_correction(&self, from: &str, to: &str) -> Result<u32> {
        let hits = self.db.lock().unwrap().query_row(
            "INSERT INTO corrections (from_text, to_text, hits) VALUES (lower(?1), ?2, 1)
             ON CONFLICT (from_text, to_text) DO UPDATE SET hits = hits + 1, last_seen = unixepoch()
             RETURNING hits",
            params![from, to],
            |row| row.get(0),
        )?;
        Ok(hits)
    }

    /// As mais recentes primeiro; `query` filtra por trecho do texto, sem diferenciar caixa.
    pub fn list(&self, query: &str, limit: u32) -> Result<Vec<Entry>> {
        let db = self.db.lock().unwrap();
        let mut statement = db.prepare(
            "SELECT id, created_at, text, app, model FROM entries
             WHERE ?1 = '' OR text LIKE '%' || ?1 || '%'
             ORDER BY created_at DESC, id DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![query, limit], |row| {
            Ok(Entry { id: row.get(0)?, created_at: row.get(1)?, text: row.get(2)?, app: row.get(3)?, model: row.get(4)? })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.db.lock().unwrap().execute("DELETE FROM entries WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        self.db.lock().unwrap().execute("DELETE FROM entries", [])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_and_searches() {
        let history = History::open(Path::new(":memory:")).unwrap();
        let add = |text: &str| {
            history.add(NewEntry { text, raw: text, app: "Notas", model: "m", duration_ms: 1 }).unwrap();
        };
        add("Reunião amanhã às três");
        add("Comprar pão");
        assert_eq!(history.list("", 10).unwrap().len(), 2);
        let found = history.list("reunião", 10).unwrap();
        assert_eq!(found.len(), 1);
        history.delete(found[0].id).unwrap();
        assert_eq!(history.list("", 10).unwrap().len(), 1);
    }

    #[test]
    fn counts_corrections() {
        let history = History::open(Path::new(":memory:")).unwrap();
        assert_eq!(history.count_correction("Work3", "worktree").unwrap(), 1);
        assert_eq!(history.count_correction("work3", "worktree").unwrap(), 2);
        assert_eq!(history.count_correction("work3", "Worktree").unwrap(), 1);
    }
}
