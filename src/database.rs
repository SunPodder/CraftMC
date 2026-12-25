use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

/// A shared object in the dependency graph. Only shared files should have a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub key: String,
    pub path: Option<PathBuf>,
}

/// A named reference to a graph node, with its explicit-installation state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub root: String,
    pub key: String,
    pub manual: bool,
}

pub struct Database {
    pub(crate) connection: Connection,
}

pub struct GraphTx<'a> {
    pub(crate) transaction: &'a rusqlite::Transaction<'a>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let connection = Connection::open(path)
            .with_context(|| format!("opening database {}", path.display()))?;
        connection.busy_timeout(Duration::from_secs(30))?;
        connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS profiles (
                 name TEXT PRIMARY KEY NOT NULL,
                 data TEXT NOT NULL,
                 projects TEXT NOT NULL DEFAULT '[]'
             );
             CREATE TABLE IF NOT EXISTS settings (
                 key TEXT PRIMARY KEY NOT NULL,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS nodes (
                 key TEXT PRIMARY KEY NOT NULL,
                 path TEXT
             );
             CREATE TABLE IF NOT EXISTS dependencies (
                 node TEXT NOT NULL REFERENCES nodes(key) ON DELETE CASCADE,
                 dependency TEXT NOT NULL REFERENCES nodes(key) ON DELETE CASCADE,
                 PRIMARY KEY (node, dependency)
             );
             CREATE INDEX IF NOT EXISTS dependencies_by_target ON dependencies(dependency);
             CREATE TABLE IF NOT EXISTS asset_sources (
                 node TEXT NOT NULL REFERENCES nodes(key) ON DELETE CASCADE,
                 url TEXT NOT NULL,
                 sha1 TEXT,
                 size INTEGER,
                 PRIMARY KEY (node, url)
             );
             CREATE TABLE IF NOT EXISTS roots (
                 root TEXT PRIMARY KEY NOT NULL,
                 node TEXT NOT NULL REFERENCES nodes(key) ON DELETE CASCADE,
                 manual INTEGER NOT NULL CHECK (manual IN (0, 1))
             );
             CREATE INDEX IF NOT EXISTS roots_by_node ON roots(node);
             CREATE TABLE IF NOT EXISTS java_checksums (
                 node TEXT PRIMARY KEY NOT NULL REFERENCES nodes(key) ON DELETE CASCADE,
                 sha256 TEXT NOT NULL
             );",
        )?;
        Ok(Self { connection })
    }

    /// Perform graph changes and orphan discovery atomically. Errors roll back all changes.
    pub fn transaction<T>(&mut self, f: impl FnOnce(&mut GraphTx<'_>) -> Result<T>) -> Result<T> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = f(&mut GraphTx {
            transaction: &transaction,
        })?;
        transaction.commit()?;
        Ok(result)
    }
}

impl GraphTx<'_> {
    /// Insert or update a node. A `None` path denotes a non-file node.
    pub fn upsert_node(&mut self, key: &str, path: Option<&Path>) -> Result<()> {
        let path = path
            .map(|path| path.to_str().context("shared file path is not UTF-8"))
            .transpose()?;
        self.transaction.execute(
            "INSERT INTO nodes (key, path) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET path = excluded.path",
            params![key, path],
        )?;
        Ok(())
    }

    /// Record a downloadable file's original source and available integrity metadata.
    pub fn set_asset_source(
        &mut self,
        key: &str,
        url: &str,
        sha1: Option<&str>,
        size: Option<u64>,
    ) -> Result<()> {
        self.transaction.execute(
            "INSERT INTO asset_sources (node, url, sha1, size) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(node, url) DO UPDATE SET
                 sha1 = COALESCE(excluded.sha1, asset_sources.sha1),
                 size = COALESCE(excluded.size, asset_sources.size)",
            params![key, url, sha1, size],
        )?;
        Ok(())
    }

    /// Replace all outgoing edges. Referenced nodes must already exist.
    pub fn replace_dependencies(&mut self, key: &str, dependencies: &[String]) -> Result<()> {
        self.require_node(key)?;
        self.transaction
            .execute("DELETE FROM dependencies WHERE node = ?1", [key])?;
        let mut insert = self.transaction.prepare_cached(
            "INSERT OR IGNORE INTO dependencies (node, dependency) VALUES (?1, ?2)",
        )?;
        for dependency in dependencies {
            insert.execute(params![key, dependency])?;
        }
        Ok(())
    }

    /// Add or replace a named root. The target node must already exist.
    pub fn set_root(&mut self, root: &str, key: &str, manual: bool) -> Result<()> {
        self.transaction.execute(
            "INSERT INTO roots (root, node, manual) VALUES (?1, ?2, ?3)
             ON CONFLICT(root) DO UPDATE SET node = excluded.node, manual = excluded.manual",
            params![root, key, manual],
        )?;
        Ok(())
    }

    pub fn remove_root(&mut self, root: &str) -> Result<()> {
        self.transaction
            .execute("DELETE FROM roots WHERE root = ?1", [root])?;
        Ok(())
    }

    pub fn roots(&self) -> Result<Vec<Root>> {
        let mut statement = self
            .transaction
            .prepare("SELECT root, node, manual FROM roots ORDER BY root")?;
        let roots = statement.query_map([], |row| {
            Ok(Root {
                root: row.get(0)?,
                key: row.get(1)?,
                manual: row.get(2)?,
            })
        })?;
        Ok(roots.collect::<rusqlite::Result<_>>()?)
    }

    pub fn dependencies(&self, key: &str) -> Result<Vec<String>> {
        let mut statement = self
            .transaction
            .prepare("SELECT dependency FROM dependencies WHERE node = ?1 ORDER BY dependency")?;
        let dependencies = statement.query_map([key], |row| row.get(0))?;
        Ok(dependencies.collect::<rusqlite::Result<_>>()?)
    }

    /// All nodes not reachable from any root, including disconnected cycles.
    pub fn orphans(&self) -> Result<Vec<Node>> {
        let mut statement = self.transaction.prepare(
            "WITH RECURSIVE reachable(key) AS (
                 SELECT node FROM roots
                 UNION
                 SELECT d.dependency FROM dependencies d JOIN reachable r ON d.node = r.key
             )
             SELECT key, path FROM nodes WHERE key NOT IN (SELECT key FROM reachable)
             ORDER BY key",
        )?;
        let nodes = statement.query_map([], |row| {
            Ok(Node {
                key: row.get(0)?,
                path: row.get::<_, Option<String>>(1)?.map(PathBuf::from),
            })
        })?;
        Ok(nodes.collect::<rusqlite::Result<_>>()?)
    }

    /// Delete only unreachable nodes. Reachability is checked inside the transaction.
    pub fn remove_nodes(&mut self, keys: &[String]) -> Result<()> {
        let mut is_reachable = self.transaction.prepare_cached(
            "WITH RECURSIVE reachable(key) AS (
                 SELECT node FROM roots
                 UNION
                 SELECT d.dependency FROM dependencies d JOIN reachable r ON d.node = r.key
             )
             SELECT 1 FROM reachable WHERE key = ?1",
        )?;
        for key in keys {
            if is_reachable
                .query_row([key], |_| Ok(()))
                .optional()?
                .is_some()
            {
                bail!("cannot remove reachable node {key}");
            }
        }
        drop(is_reachable);
        let mut delete = self
            .transaction
            .prepare_cached("DELETE FROM nodes WHERE key = ?1")?;
        for key in keys {
            delete.execute([key])?;
        }
        Ok(())
    }

    pub fn contains_node(&self, key: &str) -> Result<bool> {
        Ok(self
            .transaction
            .query_row("SELECT 1 FROM nodes WHERE key = ?1", [key], |_| Ok(()))
            .optional()?
            .is_some())
    }

    fn require_node(&self, key: &str) -> Result<()> {
        if !self.contains_node(key)? {
            bail!("unknown graph node {key}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_dependencies_and_cycles_are_collected_only_when_unreachable() -> Result<()> {
        let mut db = Database::open(Path::new(":memory:"))?;
        db.transaction(|tx| {
            for key in ["a", "b", "shared", "cycle1", "cycle2"] {
                tx.upsert_node(key, None)?;
            }
            tx.replace_dependencies("a", &["shared".into()])?;
            tx.replace_dependencies("b", &["shared".into()])?;
            tx.replace_dependencies("cycle1", &["cycle2".into()])?;
            tx.replace_dependencies("cycle2", &["cycle1".into()])?;
            tx.set_root("one", "a", true)?;
            tx.set_root("two", "b", false)?;
            tx.remove_root("one")?;
            assert_eq!(
                tx.orphans()?
                    .iter()
                    .map(|n| n.key.as_str())
                    .collect::<Vec<_>>(),
                ["a", "cycle1", "cycle2"]
            );
            assert!(tx.remove_nodes(&["shared".into()]).is_err());
            tx.remove_nodes(&["a".into(), "cycle1".into(), "cycle2".into()])?;
            tx.remove_root("two")?;
            assert_eq!(
                tx.orphans()?
                    .iter()
                    .map(|n| n.key.as_str())
                    .collect::<Vec<_>>(),
                ["b", "shared"]
            );
            Ok(())
        })
    }

    #[test]
    fn asset_sources_survive_transactions_and_follow_graph_cleanup() -> Result<()> {
        let mut db = Database::open(Path::new(":memory:"))?;
        db.transaction(|tx| {
            tx.upsert_node("file", Some(Path::new("store/file")))?;
            tx.set_asset_source("file", "https://example.test/file", Some("abc"), Some(42))?;
            tx.set_asset_source("file", "https://example.test/file", None, None)?;
            tx.set_asset_source("file", "https://mirror.test/file", Some("abc"), Some(42))?;
            tx.set_root("root", "file", true)
        })?;
        let sources: Vec<(String, Option<String>, Option<u64>)> = {
            let mut query = db
                .connection
                .prepare("SELECT url, sha1, size FROM asset_sources ORDER BY url")?;
            let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        assert_eq!(
            sources,
            vec![
                (
                    "https://example.test/file".into(),
                    Some("abc".into()),
                    Some(42)
                ),
                (
                    "https://mirror.test/file".into(),
                    Some("abc".into()),
                    Some(42)
                ),
            ]
        );
        db.transaction(|tx| {
            tx.remove_root("root")?;
            tx.remove_nodes(&["file".into()])
        })?;
        let count: u64 =
            db.connection
                .query_row("SELECT COUNT(*) FROM asset_sources", [], |row| row.get(0))?;
        assert_eq!(count, 0);
        Ok(())
    }

    #[test]
    fn failed_transaction_rolls_back_graph_changes() -> Result<()> {
        let mut db = Database::open(Path::new(":memory:"))?;
        let result: Result<()> = db.transaction(|tx| {
            tx.upsert_node("node", None)?;
            tx.set_root("root", "node", true)?;
            bail!("abort")
        });
        assert!(result.is_err());
        db.transaction(|tx| {
            assert!(tx.roots()?.is_empty());
            assert!(tx.orphans()?.is_empty());
            Ok(())
        })
    }
}
