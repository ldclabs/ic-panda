//! SQLite storage of one workspace. The store holds plaintext metadata,
//! records the caller has already sealed, encrypted content objects with
//! their ciphertext chunks, and sync jobs and the file library's backup
//! jobs, made only of ciphertext and signatures; it never sees a key.
//!
//! A store has a single owner, the client, which serializes its use; each
//! statement takes the connection lock, so [`Store::atomic`] groups the
//! owner's writes but does not isolate them from the owner's own reads.

use dmsg_types::{Error, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value BLOB NOT NULL);
-- Earlier email clients cached aliases and sending domains in plaintext.
DELETE FROM meta WHERE key IN ('email-settings-cache', 'email-screener-cache');
CREATE TABLE IF NOT EXISTS sealed (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS objects (
  key TEXT PRIMARY KEY,
  item TEXT NOT NULL,
  revision TEXT NOT NULL,
  kind TEXT NOT NULL,
  frame BLOB NOT NULL,
  state TEXT NOT NULL,
  conflict INTEGER NOT NULL,
  resolved INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS objects_state ON objects (state, created_at);
CREATE INDEX IF NOT EXISTS objects_item ON objects (item);
CREATE INDEX IF NOT EXISTS objects_kind ON objects (kind, created_at);
CREATE INDEX IF NOT EXISTS objects_conflicts ON objects (kind, conflict, resolved) WHERE conflict = 1 AND resolved = 0;
CREATE TABLE IF NOT EXISTS heads (
  item TEXT PRIMARY KEY,
  revision TEXT NOT NULL,
  kind TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS heads_kind ON heads (kind, item);
CREATE TABLE IF NOT EXISTS chunks (digest TEXT PRIMARY KEY, bytes BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS jobs (key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS sync_objects (
  upload TEXT PRIMARY KEY, object TEXT NOT NULL, version TEXT NOT NULL, value BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS sync_objects_version ON sync_objects (object, version);
CREATE TABLE IF NOT EXISTS sync_inventory (cursor INTEGER PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS sync_confirmations (key TEXT PRIMARY KEY, cursor INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS sync_confirmations_cursor ON sync_confirmations (cursor);
CREATE TABLE IF NOT EXISTS library_jobs (key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS approvals (
  id TEXT PRIMARY KEY,
  state TEXT NOT NULL,
  class TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS approvals_state ON approvals (state, created_at);
CREATE TABLE IF NOT EXISTS notification_items (
  key TEXT PRIMARY KEY,
  open INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  deadline INTEGER,
  value BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS notification_items_open ON notification_items (open, updated_at);
CREATE INDEX IF NOT EXISTS notification_items_deadline ON notification_items (deadline);
CREATE TABLE IF NOT EXISTS notification_deliveries (
  key TEXT PRIMARY KEY,
  value BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS connect_inbox (
  request_id TEXT PRIMARY KEY,
  seq INTEGER NOT NULL,
  value BLOB NOT NULL,
  done INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS connect_inbox_pending ON connect_inbox (done, seq);
CREATE TABLE IF NOT EXISTS mcp_events (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  endpoint TEXT NOT NULL,
  webhook_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  received_at INTEGER NOT NULL,
  value TEXT NOT NULL,
  UNIQUE (endpoint, webhook_id)
);
CREATE INDEX IF NOT EXISTS mcp_events_received ON mcp_events (received_at);
CREATE TABLE IF NOT EXISTS mcp_event_loss (
  endpoint TEXT PRIMARY KEY,
  through_seq INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS audit (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  at INTEGER NOT NULL,
  actor TEXT NOT NULL,
  via TEXT NOT NULL,
  action TEXT NOT NULL,
  target TEXT,
  detail TEXT,
  outcome TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS audit_actor ON audit (actor, seq);
CREATE INDEX IF NOT EXISTS audit_at ON audit (at);
";

/// One audit entry: who did what, when and through which way in.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct AuditRow {
    /// Local sequence; never reused.
    pub seq: u64,
    /// Unix milliseconds.
    pub at: u64,
    /// `owner`, or the `did:agent:` of a hosted agent.
    pub actor: String,
    /// `cli`, `gui` or `mcp`.
    pub via: String,
    /// The method or tool.
    pub action: String,
    /// What it acted on: an ID, never content.
    pub target: Option<String>,
    /// A short note, such as the capabilities of a grant.
    pub detail: Option<String>,
    /// `ok`, or the error code.
    pub outcome: String,
}

/// A relayed MCP event as stored: routing columns and the sealed payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpEventRow {
    /// Local sequence; never reused.
    pub seq: u64,
    /// The endpoint ID.
    pub endpoint: String,
    /// The delivery's `webhook-id`, or the name of a local record.
    pub webhook_id: String,
    /// `event`, `verification`, `gap`, `terminated`, `relay_gap` or `refresh_due`.
    pub kind: String,
    /// When the relay received it, in Unix milliseconds.
    pub received_at: u64,
    /// The payload sealed under the LDK.
    pub value: String,
}

/// A local version the relay has not accepted yet.
pub const LOCAL: &str = "local";
/// Durably saved in a standalone workspace, with no relay job.
pub const LOCAL_ONLY: &str = "local_only";
/// The relay accepted the version, as head or as a conflict copy.
pub const SYNCED: &str = "synced";
/// A local version the relay refused against its head; it stays a conflict
/// copy on this device and is never sent.
pub const BLOCKED: &str = "blocked";
/// A local version resealed under a newer root; its replacement is sent.
pub const REPLACED: &str = "replaced";

/// The plaintext index row of an approval request; its content is sealed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRow {
    /// Request ID, hex.
    pub id: String,
    /// The request's state.
    pub state: String,
    /// What kind of source asked, such as `cli` or `connect`; never an origin.
    pub class: String,
    /// Creation time in Unix milliseconds.
    pub created_at: u64,
    /// Deadline in Unix milliseconds.
    pub expires_at: u64,
}

/// Sentinel prefix stored in `chunks.bytes` when a synced object's container
/// chunk is already persisted in `objects.frame` (`OBJECT_CONTAINER_PREFIX + frame`).
const OBJECT_CHUNK_REF: &[u8] = b"\0dmsg-obj-ref/1:";

/// One workspace database.
pub struct Store {
    conn: Mutex<Connection>,
    rollbacks: std::sync::atomic::AtomicU64,
    mail_rollbacks: std::sync::atomic::AtomicU64,
    mail_tx: Mutex<Vec<bool>>,
}

/// Lightweight routing metadata for one current head (without loading the encrypted frame).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadMeta {
    /// Item ID.
    pub item: String,
    /// Current revision ID.
    pub revision: String,
    /// Sync state (`local`, `local_only`, `synced`, `blocked`, `replaced`).
    pub state: String,
    /// Whether this head row is marked conflicting.
    pub conflict: bool,
}

/// An encrypted object version with its routing columns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectRow {
    /// `item:revision`.
    pub key: String,
    /// Item ID.
    pub item: String,
    /// Revision ID.
    pub revision: String,
    /// Object kind, such as `vault`.
    pub kind: String,
    /// Canonical CBOR of the encrypted record.
    pub frame: Vec<u8>,
    /// [`LOCAL`], [`SYNCED`], [`BLOCKED`] or [`REPLACED`].
    pub state: String,
    /// A conflict copy beside the item's head.
    pub conflict: bool,
    /// A newer version resolved this conflict copy.
    pub resolved: bool,
    /// Creation time in Unix milliseconds.
    pub created_at: u64,
}

fn storage(error: rusqlite::Error) -> Error {
    use rusqlite::ErrorCode;
    let reason = match &error {
        rusqlite::Error::SqliteFailure(error, _) => match error.code {
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => "busy",
            ErrorCode::DiskFull => "disk_full",
            ErrorCode::PermissionDenied => "permission_denied",
            ErrorCode::ReadOnly => "read_only",
            ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => "corrupt",
            ErrorCode::ConstraintViolation => "constraint",
            _ => "database",
        },
        _ => "database",
    };
    crate::diagnostic::Diagnostic::new("storage", reason).emit();
    Error::Unavailable(format!("storage: {error}"))
}

fn cbor<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    cbor2::from_slice(bytes).map_err(|_| Error::Unavailable("corrupt record".into()))
}

/// The least key above every key starting with `prefix`, the end of its
/// range when one exists in Unicode scalar order.
fn prefix_end(prefix: &str) -> Option<String> {
    let mut end = prefix.to_string();
    while let Some(last) = end.pop() {
        let next = match u32::from(last) {
            0xD7FF => Some('\u{E000}'),
            0x10FFFF => None,
            code => char::from_u32(code + 1),
        };
        if let Some(ch) = next {
            end.push(ch);
            return Some(end);
        }
    }
    None
}

/// `?, ?, …` for `n` values.
fn marks(n: usize) -> String {
    vec!["?"; n].join(", ")
}

impl Store {
    /// Open or create the database at `path`.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path).map_err(storage)?)
    }

    /// Open an existing migration source without schema writes or creation.
    pub(crate) fn read_only(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(storage)?;
        Ok(Self {
            conn: Mutex::new(conn),
            rollbacks: Default::default(),
            mail_rollbacks: Default::default(),
            mail_tx: Default::default(),
        })
    }

    /// Copy a consistent SQLite image, including committed WAL pages.
    pub(crate) fn backup_to(&self, path: &Path) -> Result<()> {
        self.conn()
            .backup(
                rusqlite::MAIN_DB,
                path,
                None::<fn(rusqlite::backup::Progress)>,
            )
            .map_err(storage)
    }

    /// A private in-memory database.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn memory() -> Result<Self> {
        Self::init(Connection::open_in_memory().map_err(storage)?)
    }

    fn init(conn: Connection) -> Result<Self> {
        // Collected chunks give their pages back to the file system; this
        // takes effect only in a database created with it, so before WAL,
        // whose switch writes the new file's header.
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")
            .map_err(storage)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(storage)?;
        // Outbox and approval journals must survive power loss once commit returns.
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(storage)?;
        conn.pragma_update(None, "busy_timeout", 5000)
            .map_err(storage)?;
        conn.pragma_update(None, "temp_store", "MEMORY")
            .map_err(storage)?;
        conn.pragma_update(None, "cache_size", -16000)
            .map_err(storage)?;
        // Zero removed records in current pages. Historical WAL pages still
        // need checkpoint(TRUNCATE) when key wrappings are replaced or removed.
        conn.pragma_update(None, "secure_delete", "ON")
            .map_err(storage)?;
        conn.set_prepared_statement_cache_capacity(64);
        conn.execute_batch(SCHEMA).map_err(storage)?;
        Ok(Self {
            conn: Mutex::new(conn),
            rollbacks: Default::default(),
            mail_rollbacks: Default::default(),
            mail_tx: Default::default(),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Flush current pages and remove historical WAL pages. A busy reader
    /// must not turn a logically deleted key wrapping into a successful erase.
    /// Read-only import sources are preserved; only writable workspaces clean up.
    pub(crate) fn checkpoint(&self) -> Result<()> {
        let conn = self.conn();
        if conn.is_readonly(rusqlite::MAIN_DB).map_err(storage)? {
            return Ok(());
        }
        let busy: i64 = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
            .map_err(storage)?;
        ensure(
            busy == 0,
            Error::Unavailable("workspace key cleanup is blocked by a database reader".into()),
        )
    }

    /// Run `f` in one transaction; an error rolls everything back.
    ///
    /// # Errors
    /// Returns the error of `f`, or `Error::Unavailable` when SQLite fails.
    pub fn atomic<R>(&self, f: impl FnOnce(&Self) -> Result<R>) -> Result<R> {
        let (begin, commit, rollback) = if self.conn().is_autocommit() {
            ("BEGIN IMMEDIATE", "COMMIT", "ROLLBACK")
        } else {
            (
                "SAVEPOINT dmsg_atomic",
                "RELEASE dmsg_atomic",
                "ROLLBACK TO dmsg_atomic; RELEASE dmsg_atomic",
            )
        };
        self.mail_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(false);
        if let Err(err) = self.conn().execute_batch(begin).map_err(storage) {
            self.mail_tx.lock().unwrap_or_else(|e| e.into_inner()).pop();
            return Err(err);
        }
        let result = f(self).and_then(|result| {
            self.conn().execute_batch(commit).map_err(storage)?;
            Ok(result)
        });
        let touched_mail = self
            .mail_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop()
            .unwrap_or(false);
        if result.is_ok() {
            if touched_mail
                && let Some(parent) = self
                    .mail_tx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_mut()
            {
                *parent = true;
            }
        } else {
            let _ = self.conn().execute_batch(rollback);
            self.rollbacks
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if touched_mail {
                self.mail_rollbacks
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        result
    }

    /// How often [`Self::atomic`] undid its writes. A projection kept beside
    /// the store compares it to learn that it may hold undone changes.
    #[cfg(test)]
    pub(crate) fn rollbacks(&self) -> u64 {
        self.rollbacks.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Mark the active transaction (if any) as having mutated cached mail rows.
    pub(crate) fn note_mail_write(&self) {
        if let Some(active) = self
            .mail_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_mut()
        {
            *active = true;
        }
    }

    /// How often an [`Self::atomic`] transaction that mutated cached mail rolled back.
    pub(crate) fn mail_rollbacks(&self) -> u64 {
        self.mail_rollbacks
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn get<T: DeserializeOwned>(&self, table: &str, key: &str) -> Result<Option<T>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached(&format!("SELECT value FROM {table} WHERE key = ?1"))
            .map_err(storage)?;
        let bytes: Option<Vec<u8>> = stmt
            .query_row([key], |r| r.get(0))
            .optional()
            .map_err(storage)?;
        bytes.map(|b| cbor(&b)).transpose()
    }

    fn set<T: Serialize>(&self, table: &str, key: &str, value: &T) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached(&format!(
                "INSERT OR REPLACE INTO {table} (key, value) VALUES (?1, ?2)"
            ))
            .map_err(storage)?;
        stmt.execute(params![key, crate::codec::canonical(value)])
            .map(|_| ())
            .map_err(storage)
    }

    fn delete(&self, table: &str, key: &str) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached(&format!("DELETE FROM {table} WHERE key = ?1"))
            .map_err(storage)?;
        stmt.execute([key]).map(|_| ()).map_err(storage)
    }

    /// A plaintext metadata value.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails or the value is corrupt.
    pub fn meta<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        self.get("meta", key)
    }

    /// Store a plaintext metadata value. Never pass secrets.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn set_meta<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        self.set("meta", key, value)
    }

    /// Remove a metadata value.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn delete_meta(&self, key: &str) -> Result<()> {
        self.delete("meta", key)
    }

    /// Cache a verified immutable upload description, independently of the pull cursor.
    pub(crate) fn sync_put_plan(&self, plan: &crate::upload::UploadPlan) -> Result<()> {
        if let Some(previous) = self.sync_plan(&plan.upload_id)? {
            dmsg_types::ensure(previous == *plan, Error::IntegrityFailed)?;
            return Ok(());
        }
        self.conn()
            .execute(
                "INSERT INTO sync_objects(upload,object,version,value) VALUES(?1,?2,?3,?4)",
                params![
                    plan.upload_id,
                    plan.object_id,
                    plan.version_id,
                    crate::codec::canonical(plan)
                ],
            )
            .map(|_| ())
            .map_err(storage)
    }

    /// A verified plan by upload ID.
    pub(crate) fn sync_plan(&self, upload: &str) -> Result<Option<crate::upload::UploadPlan>> {
        let bytes: Option<Vec<u8>> = self
            .conn()
            .query_row(
                "SELECT value FROM sync_objects WHERE upload=?1",
                [upload],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?;
        bytes.map(|b| cbor(&b)).transpose()
    }

    /// Plans of one immutable version, including a resealed manifest under a newer root.
    pub(crate) fn sync_version_plans(
        &self,
        object: &str,
        version: &str,
    ) -> Result<Vec<crate::upload::UploadPlan>> {
        let conn = self.conn();
        let mut query = conn
            .prepare(
                "SELECT value FROM sync_objects WHERE object=?1 AND version=?2 ORDER BY rowid DESC",
            )
            .map_err(storage)?;
        let rows = query
            .query_map(params![object, version], |r| r.get::<_, Vec<u8>>(0))
            .map_err(storage)?;
        rows.map(|r| cbor(&r.map_err(storage)?)).collect()
    }

    /// All verified live plans; used for cache references, never to re-verify an incremental page.
    pub(crate) fn sync_plans(&self) -> Result<Vec<crate::upload::UploadPlan>> {
        let conn = self.conn();
        let mut query = conn
            .prepare("SELECT value FROM sync_objects")
            .map_err(storage)?;
        let rows = query
            .query_map([], |r| r.get::<_, Vec<u8>>(0))
            .map_err(storage)?;
        rows.map(|r| cbor(&r.map_err(storage)?)).collect()
    }

    pub(crate) fn sync_remove_plan(&self, upload: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM sync_objects WHERE upload=?1", [upload])
            .map(|_| ())
            .map_err(storage)
    }

    /// Stage verified snapshot metadata until its complete inventory can be applied atomically.
    pub(crate) fn sync_stage<T: Serialize>(&self, cursor: u64, entry: &T) -> Result<()> {
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO sync_inventory(cursor,value) VALUES(?1,?2)",
                params![
                    i64::try_from(cursor).map_err(|_| Error::IntegrityFailed)?,
                    crate::codec::canonical(entry)
                ],
            )
            .map(|_| ())
            .map_err(storage)
    }

    pub(crate) fn sync_staged<T: DeserializeOwned>(&self) -> Result<Vec<T>> {
        let conn = self.conn();
        let mut query = conn
            .prepare("SELECT value FROM sync_inventory ORDER BY cursor")
            .map_err(storage)?;
        let rows = query
            .query_map([], |r| r.get::<_, Vec<u8>>(0))
            .map_err(storage)?;
        rows.map(|r| cbor(&r.map_err(storage)?)).collect()
    }

    pub(crate) fn sync_clear_staged(&self) -> Result<()> {
        self.conn()
            .execute("DELETE FROM sync_inventory", [])
            .map(|_| ())
            .map_err(storage)
    }

    pub(crate) fn sync_confirm(&self, key: &str, cursor: u64) -> Result<()> {
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO sync_confirmations(key,cursor) VALUES(?1,?2)",
                params![
                    key,
                    i64::try_from(cursor).map_err(|_| Error::IntegrityFailed)?
                ],
            )
            .map(|_| ())
            .map_err(storage)
    }

    pub(crate) fn sync_confirmed(&self, key: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM sync_confirmations WHERE key=?1", [key])
            .map(|_| ())
            .map_err(storage)
    }

    pub(crate) fn sync_missing_confirmation(&self, through: u64) -> Result<bool> {
        self.conn()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_confirmations WHERE cursor<=?1)",
                [i64::try_from(through).map_err(|_| Error::IntegrityFailed)?],
                |r| r.get(0),
            )
            .map_err(storage)
    }

    /// Read a content-free notification projection, accepting v1 legacy fields during upgrade.
    pub fn notification_item(&self, id: &str) -> Result<Option<crate::notifications::Item>> {
        self.get::<crate::notifications::StoredItem>("notification_items", id)
            .map(|row| row.map(Into::into))
    }

    /// Save an already validated projection; usable inside a domain transaction.
    pub fn set_notification_item(&self, item: &crate::notifications::Item) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO notification_items (key, open, updated_at, deadline, value) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![item.id, item.open, item.updated_at.min(i64::MAX as u64) as i64, item.deadline.map(|at| at.min(i64::MAX as u64) as i64), crate::codec::canonical(item)],
        ).map(|_| ()).map_err(storage)
    }

    /// Every projection, resolved tombstones included, in stable recent-first
    /// order. Presentation and counts read [`Self::open_notification_items`].
    pub fn notification_items(&self) -> Result<Vec<crate::notifications::Item>> {
        self.notification_rows("", [])
    }

    /// Unresolved projections, and those that changed at or after `since`, in
    /// the same order. `u64::MAX` reads the unresolved ones alone.
    pub fn open_notification_items(&self, since: u64) -> Result<Vec<crate::notifications::Item>> {
        self.notification_rows(
            "WHERE open = 1 OR (open = 0 AND updated_at >= ?1)",
            [since.min(i64::MAX as u64) as i64],
        )
    }

    fn notification_rows(
        &self,
        filter: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<crate::notifications::Item>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare_cached(&format!(
                "SELECT value FROM notification_items {filter} ORDER BY updated_at DESC, key"
            ))
            .map_err(storage)?;
        let rows = statement
            .query_map(params, |row| row.get::<_, Vec<u8>>(0))
            .map_err(storage)?;
        rows.map(|row| {
            cbor::<crate::notifications::StoredItem>(&row.map_err(storage)?).map(Into::into)
        })
        .collect()
    }

    /// Persisted attempt for one stable system group.
    pub fn notification_delivery(
        &self,
        id: &str,
    ) -> Result<Option<crate::notifications::Delivery>> {
        self.get("notification_deliveries", id)
    }

    /// Reserve/update the exact coverage before an OS call.
    pub fn set_notification_delivery(
        &self,
        delivery: &crate::notifications::Delivery,
    ) -> Result<()> {
        self.set("notification_deliveries", &delivery.system_id, delivery)
    }

    /// Read platform groups for reconnection, cancellation and deadline scheduling.
    pub fn notification_deliveries(&self) -> Result<Vec<crate::notifications::Delivery>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare("SELECT value FROM notification_deliveries ORDER BY key")
            .map_err(storage)?;
        let rows = statement
            .query_map([], |row| row.get::<_, Vec<u8>>(0))
            .map_err(storage)?;
        rows.map(|row| cbor(&row.map_err(storage)?)).collect()
    }

    /// Forget a platform group only; it cannot resolve an item or read a message.
    pub fn delete_notification_delivery(&self, id: &str) -> Result<()> {
        self.delete("notification_deliveries", id)
    }

    /// One-time local migration from notification v1 metadata to v2.
    /// Removes obsolete `observed` and `cleared_at` keys without discarding
    /// `notified`, `stage`, `attempted_at`, or `snoozed_until`.
    pub fn migrate_notifications_v2(&self) -> Result<()> {
        if self
            .meta::<bool>("notification:v2_migrated")?
            .unwrap_or(false)
        {
            return Ok(());
        }
        self.atomic(|store| {
            let removed = store
                .conn()
                .execute(
                    "DELETE FROM meta WHERE key = 'notification:cleared_at' \
                     OR key LIKE 'notification:remote-observed:%' \
                     OR key LIKE 'notification:observed-ack:%'",
                    [],
                )
                .map_err(storage)?;
            let had_cursor = store.meta::<u64>("notification:cursor")?.unwrap_or(0) > 0;
            if removed > 0 || had_cursor {
                store.delete_meta("notification:snapshot")?;
                store.set_meta("notification:cursor", &0u64)?;
            }
            for item in store.notification_items()? {
                store.set_notification_item(&item)?;
            }
            let normalized = crate::notifications::settings(store)?;
            if store
                .meta::<serde_json::Value>("notification:settings")?
                .is_some()
            {
                store.set_meta("notification:settings", &normalized)?;
            }
            store.set_meta("notification:v2_migrated", &true)
        })
    }

    /// Trim expired resolved tombstones and their per-item receive and snooze
    /// markers. Domain cursors and unresolved items stay.
    pub fn prune_notifications(&self, before: u64) -> Result<()> {
        let before = before.min(i64::MAX as u64) as i64;
        self.atomic(|store| {
            let conn = store.conn();
            conn.execute(
                "DELETE FROM meta WHERE key IN (SELECT 'notification:' || kind || ':' || i.key \
                 FROM notification_items AS i, (SELECT 'seen' AS kind UNION ALL SELECT 'snooze') \
                 WHERE i.open = 0 AND i.updated_at < ?1)",
                [before],
            )
            .map_err(storage)?;
            conn.execute(
                "DELETE FROM notification_items WHERE open = 0 AND updated_at < ?1",
                [before],
            )
            .map(|_| ())
            .map_err(storage)
        })
    }

    /// A sync job: ciphertext, signatures and progress, never a key.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails or the job is corrupt.
    pub fn job<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        self.get("jobs", key)
    }

    /// Store a sync job.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn set_job<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        self.set("jobs", key, value)
    }

    /// Remove a sync job.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn delete_job(&self, key: &str) -> Result<()> {
        self.delete("jobs", key)
    }

    /// Every sync job, by key.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails or a job is corrupt.
    pub fn jobs<T: DeserializeOwned>(&self) -> Result<Vec<(String, T)>> {
        self.rows("jobs")
    }

    /// A job of the file library, a backup in flight; kept apart from the
    /// sync jobs, whose listing reads every row as a sync job.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails or the job is corrupt.
    pub fn library_job<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        self.get("library_jobs", key)
    }

    /// Store a job of the file library.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn set_library_job<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        self.set("library_jobs", key, value)
    }

    /// Remove a job of the file library.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn delete_library_job(&self, key: &str) -> Result<()> {
        self.delete("library_jobs", key)
    }

    /// Every job of the file library, by key.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails or a job is corrupt.
    pub fn library_jobs<T: DeserializeOwned>(&self) -> Result<Vec<(String, T)>> {
        self.rows("library_jobs")
    }

    fn rows<T: DeserializeOwned>(&self, table: &str) -> Result<Vec<(String, T)>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare(&format!("SELECT key, value FROM {table} ORDER BY key"))
            .map_err(storage)?;
        let rows = statement
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .map_err(storage)?;
        rows.map(|row| {
            let (key, bytes) = row.map_err(storage)?;
            Ok((key, cbor(&bytes)?))
        })
        .collect()
    }

    /// A sealed record, as the caller stored it.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn sealed(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached("SELECT value FROM sealed WHERE key = ?1")
            .map_err(storage)?;
        stmt.query_row([key], |r| r.get(0))
            .optional()
            .map_err(storage)
    }

    /// Keys of the sealed records starting with `prefix`, in order; a range
    /// of the primary key.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn sealed_keys(&self, prefix: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare_cached(
                "SELECT key FROM sealed WHERE key >= ?1 AND (?2 IS NULL OR key < ?2) ORDER BY key",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(params![prefix, prefix_end(prefix)], |r| r.get(0))
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage)
    }

    /// Inventory without reading or allocating the sealed payloads.
    pub(crate) fn sealed_sizes(&self, prefix: &str) -> Result<Vec<(String, u64)>> {
        let conn = self.conn();
        let mut query = conn
            .prepare_cached(
                "SELECT key, octet_length(value) FROM sealed WHERE key >= ?1 AND (?2 IS NULL OR key < ?2) ORDER BY key",
            )
            .map_err(storage)?;
        query
            .query_map(params![prefix, prefix_end(prefix)], |r| {
                Ok((r.get(0)?, r.get::<_, i64>(1)? as u64))
            })
            .map_err(storage)?
            .collect::<rusqlite::Result<_>>()
            .map_err(storage)
    }

    /// Exact record count and ciphertext bytes under a prefix, without loading
    /// payloads or truncating a capacity check to its first page.
    pub fn sealed_usage(&self, prefix: &str) -> Result<(u64, u64)> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached(
                "SELECT COUNT(*), COALESCE(SUM(octet_length(value)), 0) FROM sealed WHERE key >= ?1 AND (?2 IS NULL OR key < ?2)",
            )
            .map_err(storage)?;
        stmt.query_row(params![prefix, prefix_end(prefix)], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
        })
        .map_err(storage)
    }

    /// At most `limit` sealed records starting with `prefix` whose keys sort
    /// after `after`, in order, with their values.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn sealed_after(
        &self,
        prefix: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare_cached(
                "SELECT key, value FROM sealed WHERE key > ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3) \
                 ORDER BY key LIMIT ?4",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(
                params![after, prefix, prefix_end(prefix), limit as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage)
    }

    /// At most `limit` sealed records starting with `prefix` whose keys sort
    /// before `before`, the last first, with their values.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn sealed_before(
        &self,
        prefix: &str,
        before: &str,
        limit: usize,
    ) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare_cached(
                "SELECT key, value FROM sealed WHERE key < ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3) \
                 ORDER BY key DESC LIMIT ?4",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(
                params![before, prefix, prefix_end(prefix), limit as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage)
    }

    /// Store a sealed record.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn set_sealed(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached("INSERT OR REPLACE INTO sealed (key, value) VALUES (?1, ?2)")
            .map_err(storage)?;
        stmt.execute(params![key, value])
            .map(|_| ())
            .map_err(storage)
    }

    /// Remove a sealed record.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn delete_sealed(&self, key: &str) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached("DELETE FROM sealed WHERE key = ?1")
            .map_err(storage)?;
        stmt.execute([key]).map(|_| ()).map_err(storage)
    }

    /// Remove every sealed record whose key starts with `prefix`.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn delete_sealed_prefix(&self, prefix: &str) -> Result<usize> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached("DELETE FROM sealed WHERE key >= ?1 AND (?2 IS NULL OR key < ?2)")
            .map_err(storage)?;
        stmt.execute(params![prefix, prefix_end(prefix)])
            .map_err(storage)
    }

    /// Remove `key` and every sealed record whose key starts with `prefix`.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn delete_sealed_key_and_prefix(&self, key: &str, prefix: &str) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached(
                "DELETE FROM sealed WHERE key = ?1 OR (key >= ?2 AND (?3 IS NULL OR key < ?3))",
            )
            .map_err(storage)?;
        stmt.execute(params![key, prefix, prefix_end(prefix)])
            .map(|_| ())
            .map_err(storage)
    }

    /// Insert or update an approval's index row.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn put_approval(&self, row: &ApprovalRow) -> Result<()> {
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO approvals (id, state, class, created_at, expires_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    row.id,
                    row.state,
                    row.class,
                    row.created_at as i64,
                    row.expires_at as i64
                ],
            )
            .map(|_| ())
            .map_err(storage)
    }

    /// At most two approval IDs with a prefix, enough to resolve or reject
    /// an ambiguous CLI prefix without loading the entire approval index.
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn approval_ids(&self, prefix: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare("SELECT id FROM approvals WHERE id >= ?1 AND id < ?2 ORDER BY id LIMIT 2")
            .map_err(storage)?;
        let end = format!("{prefix}\u{10ffff}");
        let rows = statement
            .query_map(params![prefix, end], |r| r.get(0))
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage)
    }

    /// Approval index rows in `states`, oldest first; every row when empty.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn approvals(&self, states: &[&str]) -> Result<Vec<ApprovalRow>> {
        let filter = match states.len() {
            0 => String::new(),
            n => format!("WHERE state IN ({})", marks(n)),
        };
        let conn = self.conn();
        let mut statement = conn
            .prepare(&format!(
                "SELECT id, state, class, created_at, expires_at FROM approvals {filter} \
                 ORDER BY created_at, id"
            ))
            .map_err(storage)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(states), |r| {
                Ok(ApprovalRow {
                    id: r.get(0)?,
                    state: r.get(1)?,
                    class: r.get(2)?,
                    created_at: r.get::<_, i64>(3)? as u64,
                    expires_at: r.get::<_, i64>(4)? as u64,
                })
            })
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage)
    }

    /// How many approvals in `states` have a deadline after `after`.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn count_approvals(&self, states: &[&str], after: u64) -> Result<u64> {
        let mut values: Vec<rusqlite::types::Value> =
            states.iter().map(|s| s.to_string().into()).collect();
        values.push((after.min(i64::MAX as u64) as i64).into());
        self.conn()
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM approvals WHERE state IN ({}) AND expires_at > ?",
                    marks(states.len())
                ),
                rusqlite::params_from_iter(values),
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as u64)
            .map_err(storage)
    }

    /// Delete the approvals in `states` created before `before`; returns
    /// their IDs.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn prune_approvals(&self, states: &[&str], before: u64) -> Result<Vec<String>> {
        let mut values: Vec<rusqlite::types::Value> =
            states.iter().map(|s| s.to_string().into()).collect();
        values.push((before.min(i64::MAX as u64) as i64).into());
        let conn = self.conn();
        let mut statement = conn
            .prepare(&format!(
                "DELETE FROM approvals WHERE state IN ({}) AND created_at < ? RETURNING id",
                marks(states.len())
            ))
            .map_err(storage)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(values), |r| r.get(0))
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage)
    }

    /// Store or replace a relay mailbox entry; `done` once it is handled.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn put_inbox<T: Serialize>(
        &self,
        request: &str,
        seq: u64,
        value: &T,
        done: bool,
    ) -> Result<()> {
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO connect_inbox (request_id, seq, value, done) VALUES (?1, ?2, ?3, ?4)",
                params![request, seq as i64, crate::codec::canonical(value), done],
            )
            .map(|_| ())
            .map_err(storage)
    }

    /// A relay mailbox entry and whether it is handled.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails or the entry is corrupt.
    pub fn inbox<T: DeserializeOwned>(&self, request: &str) -> Result<Option<(T, bool)>> {
        let row: Option<(Vec<u8>, bool)> = self
            .conn()
            .query_row(
                "SELECT value, done FROM connect_inbox WHERE request_id = ?1",
                [request],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(storage)?;
        row.map(|(bytes, done)| Ok((cbor(&bytes)?, done)))
            .transpose()
    }

    /// Remove a relay mailbox entry.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn delete_inbox(&self, request: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM connect_inbox WHERE request_id = ?1", [request])
            .map(|_| ())
            .map_err(storage)
    }

    /// How many relay mailbox entries are not handled yet.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn count_inbox_pending(&self) -> Result<u64> {
        self.conn()
            .query_row(
                "SELECT COUNT(*) FROM connect_inbox WHERE done = 0",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as u64)
            .map_err(storage)
    }

    /// Relay mailbox entries in sequence order; only unhandled ones with `pending`.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails or an entry is corrupt.
    pub fn inbox_entries<T: DeserializeOwned>(&self, pending: bool) -> Result<Vec<T>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare("SELECT value FROM connect_inbox WHERE done = 0 OR ?1 = 0 ORDER BY seq")
            .map_err(storage)?;
        let rows = statement
            .query_map([pending], |r| r.get::<_, Vec<u8>>(0))
            .map_err(storage)?;
        rows.map(|row| cbor(&row.map_err(storage)?)).collect()
    }

    /// Store a relayed MCP event once per endpoint and `webhook_id`; false
    /// when it was already there.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn put_mcp_event(
        &self,
        endpoint: &str,
        webhook_id: &str,
        kind: &str,
        received_at: u64,
        value: &str,
    ) -> Result<bool> {
        self.conn()
            .execute(
                "INSERT OR IGNORE INTO mcp_events (endpoint, webhook_id, kind, received_at, value) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![endpoint, webhook_id, kind, received_at as i64, value],
            )
            .map(|n| n == 1)
            .map_err(storage)
    }

    /// Whether an endpoint's `webhook_id` is stored.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn has_mcp_event(&self, endpoint: &str, webhook_id: &str) -> Result<bool> {
        self.conn()
            .query_row(
                "SELECT 1 FROM mcp_events WHERE endpoint = ?1 AND webhook_id = ?2",
                [endpoint, webhook_id],
                |_| Ok(()),
            )
            .optional()
            .map(|row| row.is_some())
            .map_err(storage)
    }

    /// How many MCP events of `endpoint` are stored.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn count_mcp_events(&self, endpoint: &str) -> Result<u64> {
        self.conn()
            .query_row(
                "SELECT COUNT(*) FROM mcp_events WHERE endpoint = ?1",
                [endpoint],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as u64)
            .map_err(storage)
    }

    /// The MCP events of `endpoints` after `after`, oldest first.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn mcp_events(
        &self,
        endpoints: &[String],
        after: u64,
        limit: usize,
    ) -> Result<Vec<McpEventRow>> {
        if endpoints.is_empty() {
            return Ok(Vec::new());
        }
        let after = i64::try_from(after).map_err(|_| Error::InvalidInput("cursor".into()))?;
        let marks = marks(endpoints.len());
        let conn = self.conn();
        let mut statement = conn
            .prepare(&format!(
                "SELECT seq, endpoint, webhook_id, kind, received_at, value FROM mcp_events WHERE seq > ? AND endpoint IN ({marks}) ORDER BY seq LIMIT ?"
            ))
            .map_err(storage)?;
        let mut values: Vec<rusqlite::types::Value> = vec![after.into()];
        values.extend(endpoints.iter().map(|e| e.clone().into()));
        values.push((limit as i64).into());
        let rows = statement
            .query_map(rusqlite::params_from_iter(values), |r| {
                Ok(McpEventRow {
                    seq: r.get::<_, i64>(0)? as u64,
                    endpoint: r.get(1)?,
                    webhook_id: r.get(2)?,
                    kind: r.get(3)?,
                    received_at: r.get::<_, i64>(4)? as u64,
                    value: r.get(5)?,
                })
            })
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage)
    }

    /// Delete the MCP events of `endpoints` up to `through`; returns how many.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn delete_mcp_events(&self, endpoints: &[String], through: u64) -> Result<u64> {
        if endpoints.is_empty() {
            return Ok(0);
        }
        let through = i64::try_from(through).map_err(|_| Error::InvalidInput("through".into()))?;
        let marks = marks(endpoints.len());
        let mut values: Vec<rusqlite::types::Value> = vec![through.into()];
        values.extend(endpoints.iter().map(|e| e.clone().into()));
        self.conn()
            .execute(
                &format!("DELETE FROM mcp_events WHERE seq <= ? AND endpoint IN ({marks})"),
                rusqlite::params_from_iter(values),
            )
            .map(|n| n as u64)
            .map_err(storage)
    }

    /// Highest sequence lost to retention for these endpoints. Normal explicit
    /// acknowledgements do not advance it; sparse global sequences are not gaps.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn mcp_event_loss(&self, endpoints: &[String]) -> Result<u64> {
        if endpoints.is_empty() {
            return Ok(0);
        }
        self.conn().query_row(
            &format!("SELECT COALESCE(MAX(through_seq), 0) FROM mcp_event_loss WHERE endpoint IN ({})", marks(endpoints.len())),
            rusqlite::params_from_iter(endpoints),
            |row| row.get::<_, i64>(0),
        ).map(|seq| seq as u64).map_err(storage)
    }

    /// Forget loss metadata when the corresponding endpoint expires locally.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn forget_mcp_event_loss(&self, endpoints: &[String]) -> Result<()> {
        if endpoints.is_empty() {
            return Ok(());
        }
        self.conn()
            .execute(
                &format!(
                    "DELETE FROM mcp_event_loss WHERE endpoint IN ({})",
                    marks(endpoints.len())
                ),
                rusqlite::params_from_iter(endpoints),
            )
            .map(|_| ())
            .map_err(storage)
    }

    /// Keep the MCP events received at or after `since`, at most `keep` of
    /// the newest. Record per-endpoint loss and delete rows in one transaction.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn prune_mcp_events(&self, since: u64, keep: u64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction().map_err(storage)?;
        // Apply age before count: expired rows must not consume the count budget.
        for (predicate, value) in [
            ("received_at < ?1", since),
            (
                "seq <= (SELECT seq FROM mcp_events ORDER BY seq DESC LIMIT 1 OFFSET ?1)",
                keep,
            ),
        ] {
            let value =
                i64::try_from(value).map_err(|_| Error::InvalidInput("retention".into()))?;
            tx.execute(&format!(
                "INSERT INTO mcp_event_loss (endpoint, through_seq) \
                 SELECT endpoint, MAX(seq) FROM mcp_events WHERE {predicate} GROUP BY endpoint \
                 ON CONFLICT(endpoint) DO UPDATE SET through_seq = MAX(mcp_event_loss.through_seq, excluded.through_seq)"
            ), [value]).map_err(storage)?;
            tx.execute(
                &format!("DELETE FROM mcp_events WHERE {predicate}"),
                [value],
            )
            .map_err(storage)?;
        }
        tx.commit().map_err(storage)
    }

    /// Append an audit entry, keeping those at or after `since` and at most
    /// `keep` of the newest; returns its sequence.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn put_audit(&self, row: &AuditRow, since: u64, keep: u64) -> Result<u64> {
        self.atomic(|store| {
            let conn = store.conn();
            let mut insert = conn
                .prepare_cached(
                    "INSERT INTO audit (at, actor, via, action, target, detail, outcome) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(storage)?;
            insert
                .execute(params![
                    row.at as i64,
                    row.actor,
                    row.via,
                    row.action,
                    row.target,
                    row.detail,
                    row.outcome
                ])
                .map_err(storage)?;
            let seq = conn.last_insert_rowid() as u64;
            conn.prepare_cached("DELETE FROM audit WHERE at < ?1")
                .map_err(storage)?
                .execute([since as i64])
                .map_err(storage)?;
            // Sequences grow by one and are never reused, so the newest `keep`
            // are the ones above this bound.
            conn.prepare_cached("DELETE FROM audit WHERE seq <= ?1")
                .map_err(storage)?
                .execute([seq.saturating_sub(keep) as i64])
                .map_err(storage)?;
            Ok(seq)
        })
    }

    /// Audit entries before `before`, newest first, of `actor` when given.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn audit(&self, before: u64, actor: Option<&str>, limit: usize) -> Result<Vec<AuditRow>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare(
                "SELECT seq, at, actor, via, action, target, detail, outcome FROM audit
                 WHERE seq < ?1 AND (?2 IS NULL OR actor = ?2) ORDER BY seq DESC LIMIT ?3",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(
                params![before.min(i64::MAX as u64) as i64, actor, limit as i64],
                |r| {
                    Ok(AuditRow {
                        seq: r.get::<_, i64>(0)? as u64,
                        at: r.get::<_, i64>(1)? as u64,
                        actor: r.get(2)?,
                        via: r.get(3)?,
                        action: r.get(4)?,
                        target: r.get(5)?,
                        detail: r.get(6)?,
                        outcome: r.get(7)?,
                    })
                },
            )
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage)
    }

    /// Insert an object version; an existing key must hold the same frame.
    ///
    /// # Errors
    /// A different frame under the same key returns `Error::IdempotencyConflict`.
    pub fn put_object(&self, row: &ObjectRow) -> Result<()> {
        if let Some(existing) = self.object(&row.key)? {
            return ensure(existing.frame == row.frame, Error::IdempotencyConflict);
        }
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached(
                "INSERT INTO objects
                 (key, item, revision, kind, frame, state, conflict, resolved, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )
            .map_err(storage)?;
        stmt.execute(params![
            row.key,
            row.item,
            row.revision,
            row.kind,
            row.frame,
            row.state,
            row.conflict,
            row.resolved,
            row.created_at as i64
        ])
        .map(|_| ())
        .map_err(storage)
    }

    /// Local write watermark. Immutable object rows make new edits distinguishable
    /// even when the number of pending objects is unchanged.
    pub fn local_change(&self) -> Result<u64> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached("SELECT COALESCE(MAX(rowid), 0) FROM objects WHERE state = ?1")
            .map_err(storage)?;
        stmt.query_row([LOCAL], |r| r.get::<_, i64>(0))
            .map(|n| n as u64)
            .map_err(storage)
    }

    /// One object version by `item:revision`.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn object(&self, key: &str) -> Result<Option<ObjectRow>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached(
                "SELECT key, item, revision, kind, frame, state, conflict, resolved, created_at
                 FROM objects WHERE key = ?1",
            )
            .map_err(storage)?;
        stmt.query_row([key], row).optional().map_err(storage)
    }

    /// Rows are immutable, so `rowid` keeps the write order within one millisecond,
    /// where the key's random revision would put versions in an arbitrary order.
    fn select(&self, filter: &str, value: &str) -> Result<Vec<ObjectRow>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare_cached(&format!(
                "SELECT key, item, revision, kind, frame, state, conflict, resolved, created_at
                 FROM objects WHERE {filter} ORDER BY created_at, rowid"
            ))
            .map_err(storage)?;
        let rows = statement.query_map([value], row).map_err(storage)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage)
    }

    /// Object versions in one state, oldest first.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn objects_in(&self, state: &str) -> Result<Vec<ObjectRow>> {
        self.select("state = ?1", state)
    }

    pub(crate) fn objects_of_kind(&self, kind: &str) -> Result<Vec<ObjectRow>> {
        self.select("kind = ?1", kind)
    }

    /// Conflict copies of one kind that are neither resolved nor replaced.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn conflicts(&self, kind: &str) -> Result<Vec<ObjectRow>> {
        self.select(
            "conflict = 1 AND resolved = 0 AND state != 'replaced' AND kind = ?1",
            kind,
        )
    }

    /// Every stored version of one item, oldest first.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn versions(&self, item: &str) -> Result<Vec<ObjectRow>> {
        self.select("item = ?1", item)
    }

    /// How many [`Self::conflicts`] there are.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn count_conflicts(&self, kind: &str) -> Result<u64> {
        self.conn()
            .query_row(
                "SELECT COUNT(*) FROM objects
                 WHERE conflict = 1 AND resolved = 0 AND state != 'replaced' AND kind = ?1",
                [kind],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as u64)
            .map_err(storage)
    }

    /// Record that a newer version resolved this conflict copy.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn set_resolved(&self, key: &str) -> Result<()> {
        self.conn()
            .execute("UPDATE objects SET resolved = 1 WHERE key = ?1", [key])
            .map(|_| ())
            .map_err(storage)
    }

    /// Number of object versions in one state.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn count_in(&self, state: &str) -> Result<u64> {
        self.conn()
            .query_row(
                "SELECT COUNT(*) FROM objects WHERE state = ?1",
                [state],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as u64)
            .map_err(storage)
    }

    /// Set an object version's sync state and conflict flag.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn set_object(&self, key: &str, state: &str, conflict: bool) -> Result<()> {
        self.conn()
            .execute(
                "UPDATE objects SET state = ?2, conflict = ?3 WHERE key = ?1",
                params![key, state, conflict],
            )
            .map(|_| ())
            .map_err(storage)
    }

    /// Make `revision` the current version of an item.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn set_head(&self, item: &str, revision: &str, kind: &str) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached(
                "INSERT OR REPLACE INTO heads (item, revision, kind) VALUES (?1, ?2, ?3)",
            )
            .map_err(storage)?;
        stmt.execute(params![item, revision, kind])
            .map(|_| ())
            .map_err(storage)
    }

    /// Forget an item's head.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn delete_head(&self, item: &str) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached("DELETE FROM heads WHERE item = ?1")
            .map_err(storage)?;
        stmt.execute([item]).map(|_| ()).map_err(storage)
    }

    /// The current revision of an item.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn head(&self, item: &str) -> Result<Option<String>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached("SELECT revision FROM heads WHERE item = ?1")
            .map_err(storage)?;
        stmt.query_row([item], |r| r.get(0))
            .optional()
            .map_err(storage)
    }

    /// Current `(item, revision)` pairs of one kind, by item.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn heads(&self, kind: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare_cached("SELECT item, revision FROM heads WHERE kind = ?1 ORDER BY item")
            .map_err(storage)?;
        let rows = statement
            .query_map([kind], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage)
    }

    /// Routing metadata for current heads of one kind, without loading encrypted frames.
    /// Missing objects remain integrity failures.
    ///
    /// # Errors
    /// Returns `Error::IntegrityFailed` for a missing object and
    /// `Error::Unavailable` when SQLite fails.
    pub fn head_meta(&self, kind: &str) -> Result<Vec<HeadMeta>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare_cached(
                "SELECT o.item, o.revision, o.state, o.conflict
                 FROM heads h LEFT JOIN objects o ON o.key = h.item || ':' || h.revision
                 WHERE h.kind = ?1 ORDER BY h.item",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map([kind], |r| {
                let Some(item): Option<String> = r.get(0)? else {
                    return Ok(None);
                };
                Ok(Some(HeadMeta {
                    item,
                    revision: r.get(1)?,
                    state: r.get(2)?,
                    conflict: r.get::<_, i64>(3)? != 0,
                }))
            })
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage)?
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or(Error::IntegrityFailed)
    }

    /// Read a single current head's encrypted object row by item ID.
    ///
    /// # Errors
    /// Returns `Error::IntegrityFailed` if the head's object is missing and
    /// `Error::Unavailable` when SQLite fails.
    pub fn head_object(&self, item: &str, kind: &str) -> Result<Option<ObjectRow>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare_cached(
                "SELECT o.key, o.item, o.revision, o.kind, o.frame, o.state,
                        o.conflict, o.resolved, o.created_at
                 FROM heads h LEFT JOIN objects o ON o.key = h.item || ':' || h.revision
                 WHERE h.item = ?1 AND h.kind = ?2",
            )
            .map_err(storage)?;
        let found = statement
            .query_row(params![item, kind], |r| {
                if r.get::<_, Option<String>>(0)?.is_none() {
                    Ok(None)
                } else {
                    row(r).map(Some)
                }
            })
            .optional()
            .map_err(storage)?;
        match found {
            None => Ok(None),
            Some(Some(obj)) => Ok(Some(obj)),
            Some(None) => Err(Error::IntegrityFailed),
        }
    }

    /// Current object rows of one kind, by item, in one read. A missing
    /// head's object is corruption, not an item to silently leave out.
    ///
    /// # Errors
    /// Returns `Error::IntegrityFailed` for a missing object and
    /// `Error::Unavailable` when SQLite fails.
    pub fn head_objects(&self, kind: &str) -> Result<Vec<ObjectRow>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare_cached(
                "SELECT o.key, o.item, o.revision, o.kind, o.frame, o.state,
                        o.conflict, o.resolved, o.created_at
                 FROM heads h LEFT JOIN objects o ON o.key = h.item || ':' || h.revision
                 WHERE h.kind = ?1 ORDER BY h.item",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map([kind], |r| {
                if r.get::<_, Option<String>>(0)?.is_none() {
                    Ok(None)
                } else {
                    row(r).map(Some)
                }
            })
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage)?
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or(Error::IntegrityFailed)
    }

    /// A bounded batch of current encrypted rows, ordered by item ID.
    /// Missing objects remain integrity failures, including during pagination.
    pub fn head_objects_after(
        &self,
        kind: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<ObjectRow>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare_cached(
                "SELECT o.key, o.item, o.revision, o.kind, o.frame, o.state,
                    o.conflict, o.resolved, o.created_at
             FROM heads h LEFT JOIN objects o ON o.key = h.item || ':' || h.revision
             WHERE h.kind = ?1 AND h.item > ?2 ORDER BY h.item LIMIT ?3",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(params![kind, after, limit as i64], |r| {
                if r.get::<_, Option<String>>(0)?.is_none() {
                    Ok(None)
                } else {
                    row(r).map(Some)
                }
            })
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage)?
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or(Error::IntegrityFailed)
    }

    /// Store a ciphertext chunk under the SHA-256 of its bytes.
    ///
    /// # Errors
    /// A digest that does not match returns `Error::IntegrityFailed`.
    pub fn put_chunk(&self, digest: &str, bytes: &[u8]) -> Result<()> {
        ensure(
            hex::encode(*crate::codec::sha256(bytes)) == digest,
            Error::IntegrityFailed,
        )?;
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached("INSERT OR IGNORE INTO chunks (digest, bytes) VALUES (?1, ?2)")
            .map_err(storage)?;
        stmt.execute(params![digest, bytes])
            .map(|_| ())
            .map_err(storage)
    }

    /// Replace a duplicate `object_container` blob in `chunks` with a compact
    /// reference to `objects.frame` once the object row is stored under `object_key`.
    pub(crate) fn compact_object_chunk(&self, digest: &str, object_key: &str) -> Result<()> {
        use sha2::{Digest, Sha256};
        let conn = self.conn();
        let frame: Option<Vec<u8>> = conn
            .prepare_cached("SELECT frame FROM objects WHERE key = ?1")
            .map_err(storage)?
            .query_row([object_key], |r| r.get(0))
            .optional()
            .map_err(storage)?;
        let Some(frame) = frame else {
            return Ok(());
        };
        let mut hasher = Sha256::new();
        hasher.update(crate::content::OBJECT_CONTAINER_PREFIX);
        hasher.update(&frame);
        if hex::encode(hasher.finalize()) != digest {
            return Ok(());
        }
        let mut sentinel = Vec::with_capacity(OBJECT_CHUNK_REF.len() + object_key.len());
        sentinel.extend_from_slice(OBJECT_CHUNK_REF);
        sentinel.extend_from_slice(object_key.as_bytes());
        let mut stmt = conn
            .prepare_cached("INSERT OR REPLACE INTO chunks (digest, bytes) VALUES (?1, ?2)")
            .map_err(storage)?;
        stmt.execute(params![digest, sentinel])
            .map(|_| ())
            .map_err(storage)
    }

    /// A ciphertext chunk, checked against its digest.
    ///
    /// # Errors
    /// Stored bytes that no longer match return `Error::IntegrityFailed`.
    pub fn chunk(&self, digest: &str) -> Result<Option<Vec<u8>>> {
        let bytes: Option<Vec<u8>> = {
            let conn = self.conn();
            let mut stmt = conn
                .prepare_cached("SELECT bytes FROM chunks WHERE digest = ?1")
                .map_err(storage)?;
            stmt.query_row([digest], |r| r.get(0))
                .optional()
                .map_err(storage)?
        };
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        if let Some(key_bytes) = bytes.strip_prefix(OBJECT_CHUNK_REF)
            && let Ok(object_key) = std::str::from_utf8(key_bytes)
        {
            let frame: Option<Vec<u8>> = {
                let conn = self.conn();
                let mut stmt = conn
                    .prepare_cached("SELECT frame FROM objects WHERE key = ?1")
                    .map_err(storage)?;
                stmt.query_row([object_key], |r| r.get(0))
                    .optional()
                    .map_err(storage)?
            };
            if let Some(frame) = frame {
                let mut full =
                    Vec::with_capacity(crate::content::OBJECT_CONTAINER_PREFIX.len() + frame.len());
                full.extend_from_slice(&crate::content::OBJECT_CONTAINER_PREFIX);
                full.extend_from_slice(&frame);
                if hex::encode(*crate::codec::sha256(&full)) == digest {
                    return Ok(Some(full));
                }
            }
            if hex::encode(*crate::codec::sha256(&bytes)) == digest {
                return Ok(Some(bytes));
            }
            return Err(Error::IntegrityFailed);
        }
        ensure(
            hex::encode(*crate::codec::sha256(&bytes)) == digest,
            Error::IntegrityFailed,
        )?;
        Ok(Some(bytes))
    }

    /// Whether a chunk is stored.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn has_chunk(&self, digest: &str) -> Result<bool> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached("SELECT 1 FROM chunks WHERE digest = ?1")
            .map_err(storage)?;
        stmt.query_row([digest], |_| Ok(()))
            .optional()
            .map(|r| r.is_some())
            .map_err(storage)
    }

    pub(crate) fn chunk_size(&self, digest: &str) -> Result<u64> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare_cached("SELECT bytes FROM chunks WHERE digest = ?1")
            .map_err(storage)?;
        let Some(bytes): Option<Vec<u8>> = stmt
            .query_row([digest], |r| r.get(0))
            .optional()
            .map_err(storage)?
        else {
            return Ok(0);
        };
        if let Some(key_bytes) = bytes.strip_prefix(OBJECT_CHUNK_REF)
            && let Ok(object_key) = std::str::from_utf8(key_bytes)
            && let Some(frame_len) = conn
                .prepare_cached("SELECT length(frame) FROM objects WHERE key = ?1")
                .map_err(storage)?
                .query_row([object_key], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(storage)?
        {
            return Ok(crate::content::OBJECT_CONTAINER_PREFIX.len() as u64 + frame_len as u64);
        }
        Ok(bytes.len() as u64)
    }

    /// The digests of every stored chunk.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn chunk_digests(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut statement = conn
            .prepare_cached("SELECT digest FROM chunks")
            .map_err(storage)?;
        let rows = statement.query_map([], |r| r.get(0)).map_err(storage)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage)
    }

    /// Delete chunks in one transaction, then give a bounded batch of freed pages back.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when SQLite fails.
    pub fn delete_chunks(&self, digests: &[String]) -> Result<()> {
        if digests.is_empty() {
            return Ok(());
        }
        self.atomic(|store| {
            let conn = store.conn();
            let mut stmt = conn
                .prepare_cached("DELETE FROM chunks WHERE digest = ?1")
                .map_err(storage)?;
            for digest in digests {
                stmt.execute([digest]).map_err(storage)?;
            }
            Ok(())
        })?;
        let conn = self.conn();
        if !conn.is_autocommit() {
            return Ok(());
        }
        // Bound synchronous vacuum work per call so reclaiming chunks never blocks
        // the workspace mutex across tens of thousands of historical free pages.
        let budget = (digests.len().saturating_mul(320)).clamp(256, 4096);
        let mut statement = conn
            .prepare(&format!("PRAGMA incremental_vacuum({budget})"))
            .map_err(storage)?;
        let mut rows = statement.query([]).map_err(storage)?;
        while rows.next().map_err(storage)?.is_some() {}
        Ok(())
    }
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ObjectRow> {
    Ok(ObjectRow {
        key: r.get(0)?,
        item: r.get(1)?,
        revision: r.get(2)?,
        kind: r.get(3)?,
        frame: r.get(4)?,
        state: r.get(5)?,
        conflict: r.get(6)?,
        resolved: r.get(7)?,
        created_at: r.get::<_, i64>(8)? as u64,
    })
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
