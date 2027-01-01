//! Scoped SQLite databases with dedicated connection workers.

mod wire;
mod worker;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Condvar, Mutex, OnceLock, Weak,
    atomic::{AtomicU32, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use impasto::{
    CanonicalPathRegistry, ImpastoError, ImpastoType, PluginContext, PluginInitError,
    PluginRegistrar, canonicalize_target,
};
use impasto_file_system::{Scope, resolve_path};
use rusqlite::{
    Connection, ErrorCode, OpenFlags, TransactionBehavior,
    hooks::{AuthAction, AuthContext, Authorization},
};

use wire::{Cell, Column, IntMode, Params};
use worker::Worker;

pub const MAX_QUERY_ROWS: usize = 100_000;
pub const MAX_QUERY_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, ImpastoError)]
#[impasto(scope = "sqlite")]
struct SqlError(&'static str, &'static str);
impl SqlError {
    fn io() -> Self {
        Self("io", "Could not access the database")
    }
    fn busy() -> Self {
        Self("busy", "Database writer or request queue is busy")
    }
    fn closed() -> Self {
        Self("closed", "Database or transaction is closed")
    }
    fn mismatch() -> Self {
        Self("mismatch", "Invalid database value or options")
    }
    fn scope() -> Self {
        Self("outside-scope", "Database path is outside its scope")
    }
    fn too_large() -> Self {
        Self("too-large", "Query result exceeds row or byte limit")
    }
    fn migration() -> Self {
        Self(
            "migration-checksum",
            "Recorded migration differs from the supplied history",
        )
    }
}
impl From<rusqlite::Error> for SqlError {
    fn from(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::SqliteFailure(error, _) => match error.code {
                ErrorCode::DatabaseBusy => Self("busy", "Database is busy"),
                ErrorCode::DatabaseLocked => Self("locked", "Database is locked"),
                ErrorCode::ConstraintViolation => Self("constraint", "SQL constraint failed"),
                ErrorCode::ReadOnly => Self("readonly", "Database is read-only"),
                ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => {
                    Self("corrupt", "Invalid database or encryption key")
                }
                ErrorCode::TypeMismatch | ErrorCode::ParameterOutOfRange => Self::mismatch(),
                ErrorCode::CannotOpen | ErrorCode::NotFound => {
                    Self("not-found", "Database could not be opened")
                }
                ErrorCode::Unknown | ErrorCode::AuthorizationForStatementDenied => {
                    Self("syntax", "SQL statement could not be prepared")
                }
                _ => Self::io(),
            },
            rusqlite::Error::InvalidQuery | rusqlite::Error::ExecuteReturnedResults => {
                Self("syntax", "Invalid SQL statement for this operation")
            }
            _ => Self::mismatch(),
        }
    }
}

#[derive(ImpastoType)]
struct OpenOptions {
    name: String,
    scope: Option<Scope>,
    read_only: Option<bool>,
    wal: Option<bool>,
    foreign_keys: Option<bool>,
    busy_timeout_ms: Option<u32>,
    read_pool_size: Option<u32>,
    int64_mode: Option<IntMode>,
    encryption_key: Option<Cell>,
}

#[derive(ImpastoType)]
struct ExecuteResult {
    changes: f64,
    last_insert_rowid: Column,
}

#[derive(ImpastoType)]
struct SqlStatement {
    sql: String,
    params: Option<Params>,
}

#[derive(ImpastoType)]
struct Migration {
    version: u32,
    name: String,
    up: Vec<String>,
}

#[derive(ImpastoType)]
struct Applied {
    version: u32,
    name: String,
}

#[derive(ImpastoType)]
struct MigrationReport {
    from_version: u32,
    to_version: u32,
    applied: Vec<Applied>,
}

type Rows = Vec<Vec<(String, Column)>>;

fn authorize(context: AuthContext<'_>) -> Authorization {
    match context.action {
        AuthAction::Attach { .. }
        | AuthAction::Detach { .. }
        | AuthAction::Transaction { .. }
        | AuthAction::Savepoint { .. } => Authorization::Deny,
        AuthAction::Pragma { pragma_name, .. }
            if [
                "key",
                "rekey",
                "writable_schema",
                "temp_store_directory",
                "data_store_directory",
            ]
            .iter()
            .any(|name| pragma_name.eq_ignore_ascii_case(name)) =>
        {
            Authorization::Deny
        }
        _ => Authorization::Allow,
    }
}

fn user_sql<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> Result<T, SqlError>,
) -> Result<T, SqlError> {
    conn.authorizer(Some(authorize));
    let result = f(conn);
    conn.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
    result
}

fn execute(
    conn: &Connection,
    statement: SqlStatement,
    mode: IntMode,
) -> Result<ExecuteResult, SqlError> {
    user_sql(conn, |conn| {
        let mut stmt = conn.prepare(&statement.sql)?;
        statement.params.unwrap_or_default().bind(&mut stmt)?;
        let changes = stmt.raw_execute()?;
        Ok(ExecuteResult {
            changes: f64::from(u32::try_from(changes).map_err(|_| SqlError::mismatch())?),
            last_insert_rowid: Column::rowid(conn.last_insert_rowid(), mode),
        })
    })
}

fn query(
    conn: &Connection,
    sql: &str,
    params: Params,
    mode: IntMode,
    reader: bool,
    max_rows: usize,
    max_bytes: usize,
) -> Result<Option<Rows>, SqlError> {
    user_sql(conn, |conn| {
        let mut stmt = conn.prepare(sql)?;
        if reader && !stmt.readonly() {
            return Ok(None);
        }
        let names = stmt
            .column_names()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        params.bind(&mut stmt)?;
        let mut iter = stmt.raw_query();
        let mut result = Vec::new();
        let mut total_bytes = 0usize;
        while let Some(row) = iter.next()? {
            if result.len() >= max_rows {
                return Err(SqlError::too_large());
            }
            let mut cells = Vec::with_capacity(names.len());
            for (index, name) in names.iter().enumerate() {
                let col = Column::from_sql(row.get_ref(index)?, mode)?;
                total_bytes = total_bytes
                    .saturating_add(name.len())
                    .saturating_add(col.approx_bytes());
                if total_bytes > max_bytes {
                    return Err(SqlError::too_large());
                }
                cells.push((name.clone(), col));
            }
            result.push(cells);
        }
        Ok(Some(result))
    })
}

fn has_reserved_sidecar_suffix_bytes(bytes: &[u8]) -> bool {
    [b"-wal".as_slice(), b"-shm", b"-journal"]
        .iter()
        .any(|suffix| {
            bytes.len() >= suffix.len()
                && bytes[bytes.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        })
}

fn has_reserved_sidecar_suffix(name: &str) -> bool {
    has_reserved_sidecar_suffix_bytes(name.as_bytes())
}

fn reserved_sidecar_error() -> SqlError {
    SqlError(
        "mismatch",
        "Database name cannot end with reserved sidecar suffix -wal, -shm, or -journal",
    )
}

fn reject_file_symlink(file: &Path) -> Result<(), SqlError> {
    match file.symlink_metadata() {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(SqlError::scope()),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(SqlError::io()),
    }
}

fn ensure_target_name_not_reserved(resolved: &Path) -> Result<(), SqlError> {
    if resolved
        .file_name()
        .is_some_and(|part| has_reserved_sidecar_suffix_bytes(part.as_encoded_bytes()))
    {
        return Err(reserved_sidecar_error());
    }
    Ok(())
}

fn validate_target_path(raw: &Path) -> Result<PathBuf, SqlError> {
    reject_file_symlink(raw)?;
    let resolved = canonicalize_target(raw).map_err(|_| SqlError::io())?;
    ensure_target_name_not_reserved(&resolved)?;
    Ok(resolved)
}

fn path(ctx: &PluginContext, name: &str, scope: Option<Scope>) -> Result<PathBuf, SqlError> {
    if name.is_empty() || name == ":memory:" {
        return Err(SqlError::mismatch());
    }
    if has_reserved_sidecar_suffix(name) {
        return Err(reserved_sidecar_error());
    }
    let resolved = resolve_path(
        ctx,
        scope.unwrap_or(Scope::ApplicationSupport),
        &format!("databases/{name}"),
    )
    .map_err(|_| SqlError::scope())?;
    if resolved
        .file_name()
        .is_some_and(|part| has_reserved_sidecar_suffix_bytes(part.as_encoded_bytes()))
    {
        return Err(reserved_sidecar_error());
    }
    Ok(resolved)
}

fn configure(conn: &Connection, options: &OpenOptions) -> Result<(), SqlError> {
    if let Some(key) = &options.encryption_key {
        configure_key(conn, key)?;
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
    }
    conn.busy_timeout(Duration::from_millis(u64::from(
        options.busy_timeout_ms.unwrap_or(5_000),
    )))?;
    conn.pragma_update(None, "foreign_keys", options.foreign_keys.unwrap_or(true))?;
    conn.pragma_update(None, "trusted_schema", false)?;
    Ok(())
}

#[cfg(feature = "sqlcipher")]
fn configure_key(conn: &Connection, key: &Cell) -> Result<(), SqlError> {
    use rusqlite::types::Value;
    use zeroize::Zeroizing;

    match &key.0 {
        Value::Text(passphrase) if !passphrase.is_empty() => {
            conn.pragma_update(None, "key", passphrase)?
        }
        Value::Blob(bytes) if bytes.len() == 32 => {
            let key = Zeroizing::new(format!(
                "x'{}'",
                Zeroizing::new(hex::encode(bytes)).as_str()
            ));
            conn.pragma_update(None, "key", key.as_str())?;
        }
        _ => return Err(SqlError::mismatch()),
    }
    Ok(())
}

#[cfg(not(feature = "sqlcipher"))]
fn configure_key(_: &Connection, _: &Cell) -> Result<(), SqlError> {
    Err(SqlError(
        "encryption-not-enabled",
        "Enable the sqlcipher feature to open an encrypted database",
    ))
}

#[derive(Clone, PartialEq, Eq)]
struct OpenProfile {
    read_only: bool,
    wal: bool,
    encrypted: bool,
    key_digest: Option<[u8; 32]>,
}

impl OpenProfile {
    fn from_options(options: &OpenOptions) -> Self {
        Self {
            read_only: options.read_only.unwrap_or(false),
            wal: options.wal.unwrap_or(true),
            encrypted: options.encryption_key.is_some(),
            key_digest: options.encryption_key.as_ref().and_then(key_digest),
        }
    }
}

fn key_digest(key: &Cell) -> Option<[u8; 32]> {
    use rusqlite::types::Value;
    match &key.0 {
        Value::Text(passphrase) => Some(impasto_crypto::sha256(passphrase.as_bytes())),
        Value::Blob(bytes) => Some(impasto_crypto::sha256(bytes)),
        _ => None,
    }
}

enum Entry {
    Opening {
        primary: PathBuf,
    },
    Open {
        primary: PathBuf,
        worker: Weak<Worker>,
        lease: Weak<()>,
        options: OpenProfile,
    },
    Deleting {
        primary: PathBuf,
    },
}

struct DatabaseRegistry {
    entries: CanonicalPathRegistry<Entry>,
    changed: Condvar,
}

static OPEN_DATABASES: OnceLock<DatabaseRegistry> = OnceLock::new();

fn database_registry() -> &'static DatabaseRegistry {
    OPEN_DATABASES.get_or_init(|| DatabaseRegistry {
        entries: CanonicalPathRegistry::new(),
        changed: Condvar::new(),
    })
}

fn remove_matching_keys(
    entries: &mut std::collections::BTreeMap<PathBuf, Entry>,
    keys: &[PathBuf],
    predicate: impl Fn(&Entry) -> bool,
) {
    for key in keys {
        if entries.get(key).is_some_and(&predicate) {
            entries.remove(key);
        }
    }
}

fn prune_expired_entries(entries: &mut std::collections::BTreeMap<PathBuf, Entry>) {
    entries.retain(|_, entry| match entry {
        Entry::Open { lease, .. } => lease.strong_count() > 0,
        Entry::Opening { .. } | Entry::Deleting { .. } => true,
    });
}

pub(crate) struct PathLease {
    token: Option<Arc<()>>,
    primary: PathBuf,
    keys: [PathBuf; 4],
}

impl Drop for PathLease {
    fn drop(&mut self) {
        self.token.take();
        if let Some(registry) = OPEN_DATABASES.get()
            && let Ok(mut entries) = registry.entries.lock()
        {
            remove_matching_keys(&mut entries, &self.keys, |entry| {
                matches!(
                    entry,
                    Entry::Open { primary, lease, .. }
                        if primary == &self.primary && lease.strong_count() == 0
                )
            });
            registry.changed.notify_all();
        }
    }
}

struct OpenGuard<'a> {
    primary: PathBuf,
    keys: [PathBuf; 4],
    registry: &'a DatabaseRegistry,
    active: bool,
}

impl Drop for OpenGuard<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Ok(mut entries) = self.registry.entries.lock() {
            remove_matching_keys(
                &mut entries,
                &self.keys,
                |entry| matches!(entry, Entry::Opening { primary } if primary == &self.primary),
            );
            self.registry.changed.notify_all();
        }
    }
}

struct DeleteGuard<'a> {
    primary: PathBuf,
    keys: [PathBuf; 4],
    registry: &'a DatabaseRegistry,
}

impl Drop for DeleteGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut entries) = self.registry.entries.lock() {
            remove_matching_keys(
                &mut entries,
                &self.keys,
                |entry| matches!(entry, Entry::Deleting { primary } if primary == &self.primary),
            );
            self.registry.changed.notify_all();
        }
    }
}

fn raw_sidecars(file: &Path) -> [PathBuf; 3] {
    ["-wal", "-shm", "-journal"].map(|suffix| {
        let mut name = file.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    })
}

fn canonical_group(file: &Path) -> Result<[PathBuf; 4], SqlError> {
    let sidecar_paths = raw_sidecars(file);
    let keys = [
        canonicalize_target(file).map_err(|_| SqlError::io())?,
        canonicalize_target(&sidecar_paths[0]).map_err(|_| SqlError::io())?,
        canonicalize_target(&sidecar_paths[1]).map_err(|_| SqlError::io())?,
        canonicalize_target(&sidecar_paths[2]).map_err(|_| SqlError::io())?,
    ];
    let mut seen = BTreeSet::new();
    for key in &keys {
        if !seen.insert(key) {
            return Err(SqlError::scope());
        }
    }
    Ok(keys)
}

fn sidecars(file: &Path) -> Result<[PathBuf; 3], SqlError> {
    let result = raw_sidecars(file);
    for sidecar in &result {
        match sidecar.symlink_metadata() {
            Ok(metadata) if !metadata.is_file() => return Err(SqlError::scope()),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(SqlError::io()),
        }
    }
    Ok(result)
}

fn ensure_sidecars_not_sqlite_databases(sidecars: &[PathBuf; 3]) -> Result<(), SqlError> {
    use std::io::Read as _;

    const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
    for sidecar in sidecars {
        let mut file = match std::fs::File::open(sidecar) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(SqlError::io()),
        };
        let mut header = [0u8; 16];
        let mut read = 0usize;
        while read < header.len() {
            match file.read(&mut header[read..]) {
                Ok(0) => break,
                Ok(count) => read += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(SqlError::io()),
            }
        }
        if read == header.len() && &header == SQLITE_HEADER {
            return Err(SqlError(
                "mismatch",
                "Refusing to open or delete when a companion path contains a SQLite database header",
            ));
        }
    }
    Ok(())
}

fn acquire_open_slot(
    keys: &[PathBuf; 4],
    profile: &OpenProfile,
) -> Result<Option<Arc<Worker>>, SqlError> {
    acquire_open_slot_with_hook(keys, profile, || {})
}

fn acquire_open_slot_with_hook(
    keys: &[PathBuf; 4],
    profile: &OpenProfile,
    on_profile_mismatch: impl FnOnce(),
) -> Result<Option<Arc<Worker>>, SqlError> {
    let registry = database_registry();
    let mut entries = registry.entries.lock().map_err(|_| SqlError::closed())?;
    let primary = &keys[0];
    loop {
        prune_expired_entries(&mut entries);
        match entries.get(primary) {
            Some(Entry::Opening { primary: owner }) if owner == primary => {
                entries = registry
                    .changed
                    .wait(entries)
                    .map_err(|_| SqlError::closed())?;
                continue;
            }
            Some(Entry::Open {
                primary: owner,
                worker,
                lease,
                options,
            }) if owner == primary => {
                if let Some(shared) = worker.upgrade() {
                    if options != profile {
                        on_profile_mismatch();
                        // Drop the registry guard before `shared` so that if this is the
                        // last strong reference, Worker::drop -> PathLease::drop does not
                        // re-enter `registry.entries` and self-deadlock.
                        drop(entries);
                        drop(shared);
                        return Err(SqlError::mismatch());
                    }
                    return Ok(Some(shared));
                }
                if lease.strong_count() > 0 {
                    // Previous worker is dropping and joining its threads; wait for FDs to close.
                    entries = registry
                        .changed
                        .wait(entries)
                        .map_err(|_| SqlError::closed())?;
                    continue;
                }
            }
            Some(_) => return Err(SqlError::busy()),
            None => {}
        }
        if keys.iter().any(|key| entries.contains_key(key)) {
            return Err(SqlError::busy());
        }
        for key in keys {
            entries.insert(
                key.clone(),
                Entry::Opening {
                    primary: primary.clone(),
                },
            );
        }
        return Ok(None);
    }
}

fn open(ctx: &PluginContext, options: OpenOptions) -> Result<Database, SqlError> {
    if !cfg!(feature = "sqlcipher") && options.encryption_key.is_some() {
        return Err(SqlError(
            "encryption-not-enabled",
            "Enable the sqlcipher feature to open an encrypted database",
        ));
    }
    let mode = options.int64_mode.unwrap_or_default();
    if options.name == ":memory:" {
        if options.read_only == Some(true) {
            return Err(SqlError::mismatch());
        }
        let writer = Connection::open_in_memory()?;
        configure(&writer, &options)?;
        return Ok(Database {
            worker: Mutex::new(Some(Worker::new(writer, Vec::new(), None)?)),
            mode,
            runtime: ctx.runtime().clone(),
        });
    }
    let path = validate_target_path(&path(ctx, &options.name, options.scope)?)?;
    let keys = canonical_group(&path)?;
    let profile = OpenProfile::from_options(&options);
    if let Some(shared) = acquire_open_slot(&keys, &profile)? {
        return Ok(Database {
            worker: Mutex::new(Some(shared)),
            mode,
            runtime: ctx.runtime().clone(),
        });
    }
    let registry = database_registry();
    let mut guard = OpenGuard {
        primary: keys[0].clone(),
        keys: keys.clone(),
        registry,
        active: true,
    };
    let companion_paths = sidecars(&path)?;
    // Unconditionally guard all companion paths: SQLite can also open or unlink a standalone
    // SQLite file at -wal/-shm/-journal when opening an existing non-empty main database.
    ensure_sidecars_not_sqlite_databases(&companion_paths)?;
    let writable = !profile.read_only;
    if writable {
        std::fs::create_dir_all(path.parent().ok_or_else(SqlError::scope)?)
            .map_err(|_| SqlError::io())?;
    }
    let flags = if writable {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let writer = Connection::open_with_flags(&path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    configure(&writer, &options)?;
    let wal = if profile.wal {
        if writable {
            writer.query_row("PRAGMA journal_mode=WAL", [], |row| row.get::<_, String>(0))?
        } else {
            writer.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))?
        }
    } else {
        String::new()
    };
    let readers = if wal.eq_ignore_ascii_case("wal") {
        if writable {
            writer.pragma_update(None, "synchronous", "NORMAL")?;
        }
        let count = options.read_pool_size.unwrap_or(2);
        if count > 16 {
            return Err(SqlError::mismatch());
        }
        (0..count)
            .map(|_| {
                let conn = Connection::open_with_flags(
                    &path,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                configure(&conn, &options)?;
                Ok(conn)
            })
            .collect::<Result<_, SqlError>>()?
    } else {
        Vec::new()
    };
    let token = Arc::new(());
    let lease_weak = Arc::downgrade(&token);
    let lease = PathLease {
        token: Some(token),
        primary: keys[0].clone(),
        keys: keys.clone(),
    };
    let worker = Worker::new(writer, readers, Some(lease))?;
    let mut entries = registry.entries.lock().map_err(|_| SqlError::closed())?;
    for key in &keys {
        entries.insert(
            key.clone(),
            Entry::Open {
                primary: keys[0].clone(),
                worker: Arc::downgrade(&worker),
                lease: Weak::clone(&lease_weak),
                options: profile.clone(),
            },
        );
    }
    guard.active = false;
    registry.changed.notify_all();
    drop(entries);
    Ok(Database {
        worker: Mutex::new(Some(worker)),
        mode,
        runtime: ctx.runtime().clone(),
    })
}

#[impasto::object]
struct Database {
    worker: Mutex<Option<Arc<Worker>>>,
    mode: IntMode,
    runtime: impasto::Runtime,
}

impl Database {
    fn active_worker(&self) -> Result<Arc<Worker>, SqlError> {
        self.worker
            .lock()
            .map_err(|_| SqlError::closed())?
            .clone()
            .ok_or_else(SqlError::closed)
    }
}

#[impasto::export]
impl Database {
    #[impasto::method(blocking)]
    pub fn execute(&self, sql: String, params: Option<Params>) -> Result<ExecuteResult, SqlError> {
        let mode = self.mode;
        self.active_worker()?.write(None, move |conn| {
            execute(conn, SqlStatement { sql, params }, mode)
        })
    }
    #[impasto::method(blocking)]
    pub fn query(&self, sql: String, params: Option<Params>) -> Result<Rows, SqlError> {
        let mode = self.mode;
        let worker = self.active_worker()?;
        let read_sql = sql.clone();
        let read_params = params.clone();
        let result = worker.read(move |conn| {
            query(
                conn,
                &read_sql,
                read_params.unwrap_or_default(),
                mode,
                true,
                MAX_QUERY_ROWS,
                MAX_QUERY_BYTES,
            )
        })?;
        if let Some(result) = result {
            return Ok(result);
        }
        worker.write(None, move |conn| {
            query(
                conn,
                &sql,
                params.unwrap_or_default(),
                mode,
                false,
                MAX_QUERY_ROWS,
                MAX_QUERY_BYTES,
            )
            .map(Option::unwrap_or_default)
        })
    }
    #[impasto::method(blocking)]
    pub fn batch(&self, statements: Vec<SqlStatement>) -> Result<Vec<ExecuteResult>, SqlError> {
        let mode = self.mode;
        self.active_worker()?.write(None, move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let result = statements
                .into_iter()
                .map(|statement| execute(&tx, statement, mode))
                .collect::<Result<_, _>>()?;
            tx.commit()?;
            Ok(result)
        })
    }
    #[impasto::method(resource)]
    pub async fn begin_transaction(&self) -> Result<SqlTransaction, SqlError> {
        // A lease waits on its own worker, independent of the JavaScript queue.
        let worker = self.active_worker()?;
        let mode = self.mode;
        self.runtime
            .spawn_blocking_with_cancel(move |cancel| {
                if cancel.is_cancelled() {
                    return Err(SqlError::closed());
                }
                let lease = worker.begin()?;
                if cancel.is_cancelled() {
                    worker.drop_lease(lease);
                    return Err(SqlError::closed());
                }
                Ok(SqlTransaction {
                    lease,
                    worker: Mutex::new(Some(worker)),
                    mode,
                    sequence: AtomicU32::new(0),
                })
            })
            .await
            .map_err(|_| SqlError::closed())?
    }
    #[impasto::method(blocking)]
    pub fn migrate(&self, migrations: Vec<Migration>) -> Result<MigrationReport, SqlError> {
        self.active_worker()?
            .write(None, move |conn| migrate(conn, migrations))
    }
    #[impasto::method(blocking)]
    pub fn checkpoint(&self, mode: Option<String>) -> Result<(), SqlError> {
        let mode = match mode.as_deref().unwrap_or("passive") {
            "passive" => "PRAGMA wal_checkpoint(PASSIVE)",
            "full" => "PRAGMA wal_checkpoint(FULL)",
            "truncate" => "PRAGMA wal_checkpoint(TRUNCATE)",
            "restart" => "PRAGMA wal_checkpoint(RESTART)",
            _ => return Err(SqlError::mismatch()),
        };
        self.active_worker()?.write(None, move |conn| {
            let blocked = conn.query_row(mode, [], |row| row.get::<_, u32>(0))?;
            if blocked != 0 {
                return Err(SqlError("busy", "Checkpoint could not finish"));
            }
            Ok(())
        })
    }
    #[impasto::method(blocking)]
    pub fn dispose(&self) -> Result<(), SqlError> {
        let worker = self.worker.lock().map_err(|_| SqlError::closed())?.take();
        drop(worker);
        Ok(())
    }
}

#[impasto::object]
struct SqlTransaction {
    worker: Mutex<Option<Arc<Worker>>>,
    lease: u64,
    mode: IntMode,
    sequence: AtomicU32,
}

impl SqlTransaction {
    fn active_worker(&self) -> Result<Arc<Worker>, SqlError> {
        self.worker
            .lock()
            .map_err(|_| SqlError::closed())?
            .clone()
            .ok_or_else(SqlError::closed)
    }
}

impl Drop for SqlTransaction {
    fn drop(&mut self) {
        if let Some(worker) = self
            .worker
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            worker.drop_lease(self.lease);
        }
    }
}

#[impasto::export]
impl SqlTransaction {
    #[impasto::method(blocking)]
    pub fn execute(&self, sql: String, params: Option<Params>) -> Result<ExecuteResult, SqlError> {
        let mode = self.mode;
        self.active_worker()?.write(Some(self.lease), move |conn| {
            execute(conn, SqlStatement { sql, params }, mode)
        })
    }
    #[impasto::method(blocking)]
    pub fn query(&self, sql: String, params: Option<Params>) -> Result<Rows, SqlError> {
        let mode = self.mode;
        self.active_worker()?.write(Some(self.lease), move |conn| {
            query(
                conn,
                &sql,
                params.unwrap_or_default(),
                mode,
                false,
                MAX_QUERY_ROWS,
                MAX_QUERY_BYTES,
            )
            .map(Option::unwrap_or_default)
        })
    }
    #[impasto::method(blocking)]
    pub fn savepoint(&self) -> Result<u32, SqlError> {
        let id = self.sequence.fetch_add(1, Ordering::Relaxed);
        self.active_worker()?.write(Some(self.lease), move |conn| {
            conn.execute_batch(&format!("SAVEPOINT impasto_{id}"))?;
            Ok(id)
        })
    }
    #[impasto::method(blocking)]
    pub fn release_savepoint(&self, id: u32, rollback: bool) -> Result<(), SqlError> {
        self.active_worker()?.write(Some(self.lease), move |conn| {
            if rollback {
                conn.execute_batch(&format!("ROLLBACK TO impasto_{id}"))?;
            }
            Ok(conn.execute_batch(&format!("RELEASE impasto_{id}"))?)
        })
    }
    #[impasto::method(blocking)]
    pub fn finish(&self, commit: bool) -> Result<(), SqlError> {
        let worker = self
            .worker
            .lock()
            .map_err(|_| SqlError::closed())?
            .take()
            .ok_or_else(SqlError::closed)?;
        worker.end(self.lease, commit)
    }
}

fn migrate(conn: &mut Connection, migrations: Vec<Migration>) -> Result<MigrationReport, SqlError> {
    if migrations
        .iter()
        .any(|m| m.version == 0 || m.name.trim().is_empty() || m.up.is_empty())
        || migrations
            .windows(2)
            .any(|items| items[0].version >= items[1].version)
    {
        return Err(SqlError::migration());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS _impasto_migrations(version INTEGER PRIMARY KEY, name TEXT NOT NULL, checksum TEXT NOT NULL, applied_at_ms INTEGER NOT NULL)")?;
    let history = {
        let mut stmt =
            tx.prepare("SELECT version, name, checksum FROM _impasto_migrations ORDER BY version")?;
        stmt.query_map([], |row| {
            Ok((
                row.get::<_, u32>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?
    };
    if history.len() > migrations.len() {
        return Err(SqlError::migration());
    }
    let from_version = history.last().map_or(0, |entry| entry.0);
    let mut applied = Vec::new();
    for (index, migration) in migrations.into_iter().enumerate() {
        let sql = migration
            .up
            .iter()
            .map(|sql| sql.replace("\r\n", "\n"))
            .collect::<Vec<_>>();
        let mut normalized = Vec::new();
        for sql in &sql {
            let sql = sql.trim();
            normalized.extend_from_slice(&(sql.len() as u64).to_le_bytes());
            normalized.extend_from_slice(sql.as_bytes());
        }
        let checksum = hex::encode(impasto_crypto::sha256(&normalized));
        let version = migration.version;
        let name = migration.name;
        if let Some(stored) = history.get(index) {
            if *stored != (version, name, checksum) {
                return Err(SqlError::migration());
            }
            continue;
        }
        for statement in sql {
            user_sql(&tx, |conn| Ok(conn.execute_batch(&statement)?))?;
        }
        let applied_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|value| i64::try_from(value.as_millis()).ok())
            .unwrap_or_default();
        tx.execute(
            "INSERT INTO _impasto_migrations VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![version, name, checksum, applied_at],
        )?;
        tx.pragma_update(None, "user_version", version)?;
        applied.push(Applied { version, name });
    }
    let to_version = applied.last().map_or(from_version, |entry| entry.version);
    tx.commit()?;
    Ok(MigrationReport {
        from_version,
        to_version,
        applied,
    })
}

#[impasto::module(name = "Sqlite", specifier = "@impasto/sqlite/native", init = init)]
struct Sqlite(PluginContext);
impl Sqlite {
    fn init(ctx: &PluginContext) -> Result<Self, PluginInitError> {
        Ok(Self(ctx.clone()))
    }
}
#[impasto::export]
impl Sqlite {
    pub fn is_sqlite_host_available(&self) -> bool {
        self.0.is_hosted()
    }
    #[impasto::method(resource)]
    pub async fn open_database(&self, options: OpenOptions) -> Result<Database, SqlError> {
        let ctx = self.0.clone();
        self.0
            .runtime()
            .spawn_blocking_with_cancel(move |cancel| {
                if cancel.is_cancelled() {
                    return Err(SqlError::closed());
                }
                open(&ctx, options)
            })
            .await
            .map_err(|_| SqlError::closed())?
    }
    #[impasto::method(blocking)]
    pub fn delete_database(&self, name: String, scope: Option<Scope>) -> Result<(), SqlError> {
        let file = validate_target_path(&path(&self.0, &name, scope)?)?;
        let keys = canonical_group(&file)?;
        let registry = database_registry();
        {
            let mut entries = registry.entries.lock().map_err(|_| SqlError::closed())?;
            prune_expired_entries(&mut entries);
            if keys.iter().any(|key| entries.contains_key(key)) {
                return Err(SqlError::busy());
            }
            for key in &keys {
                entries.insert(
                    key.clone(),
                    Entry::Deleting {
                        primary: keys[0].clone(),
                    },
                );
            }
        }
        let _guard = DeleteGuard {
            primary: keys[0].clone(),
            keys,
            registry,
        };
        let sidecars = sidecars(&file)?;
        ensure_sidecars_not_sqlite_databases(&sidecars)?;
        remove(&file)?;
        for sidecar in sidecars {
            remove(&sidecar)?;
        }
        Ok(())
    }
}
fn remove(path: &Path) -> Result<(), SqlError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(SqlError::io()),
    }
}

/// Registers the native SQLite bindings.
pub fn register(registrar: &mut PluginRegistrar) {
    registrar.add(Sqlite::plugin());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_applied_migrations_and_rolls_back_failed_steps() -> Result<(), SqlError> {
        let mut connection = Connection::open_in_memory()?;
        let table = || Migration {
            version: 1,
            name: "notes".into(),
            up: vec!["CREATE TABLE notes (name TEXT NOT NULL)".into()],
        };
        assert_eq!(migrate(&mut connection, vec![table()])?.to_version, 1);
        assert!(migrate(&mut connection, vec![table()])?.applied.is_empty());
        let failed = Migration {
            version: 2,
            name: "atomic".into(),
            up: vec![
                "INSERT INTO notes VALUES ('temporary')".into(),
                "SELECT FROM".into(),
            ],
        };
        assert!(migrate(&mut connection, vec![table(), failed]).is_err());
        let count =
            connection.query_row("SELECT count(*) FROM notes", [], |row| row.get::<_, u32>(0))?;
        assert_eq!(count, 0);
        let changed = Migration {
            up: vec!["SELECT 1".into()],
            ..table()
        };
        let code = migrate(&mut connection, vec![changed])
            .err()
            .map(|error| error.code());
        assert_eq!(code, Some("migration-checksum"));
        Ok(())
    }

    #[test]
    fn wal_readers_see_committed_state_while_the_writer_owns_a_transaction() -> Result<(), SqlError>
    {
        let file = tempfile::NamedTempFile::new().map_err(|_| SqlError::io())?;
        let writer = Connection::open(file.path())?;
        writer
            .execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE notes (name TEXT NOT NULL)")?;
        let read = Connection::open_with_flags(file.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let pool = Worker::new(writer, vec![read], None)?;
        let lease = pool.begin()?;
        pool.write(Some(lease), |connection| {
            connection.execute("INSERT INTO notes VALUES ('temporary')", [])?;
            Ok(())
        })?;
        let count = |connection: &mut Connection| {
            Ok(connection
                .query_row("SELECT count(*) FROM notes", [], |row| row.get::<_, u32>(0))?)
        };
        assert_eq!(pool.read(count)?, 0);
        pool.drop_lease(lease);
        assert_eq!(pool.write(None, count)?, 0);
        pool.close()?;
        assert!(pool.read(count).is_err());
        Ok(())
    }

    #[test]
    fn two_contexts_coordinate_canonical_path_leases_while_distinct_dirs_stay_independent()
    -> Result<(), SqlError> {
        let shared_dir = tempfile::tempdir().map_err(|_| SqlError::io())?;
        let other_dir = tempfile::tempdir().map_err(|_| SqlError::io())?;

        let ctx_a = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(shared_dir.path()).map_err(|_| SqlError::io())?,
            |_| false,
        );
        let ctx_b = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(shared_dir.path()).map_err(|_| SqlError::io())?,
            |_| false,
        );
        let ctx_other = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(other_dir.path()).map_err(|_| SqlError::io())?,
            |_| false,
        );

        let options = || OpenOptions {
            name: "shared-window.sqlite".into(),
            scope: None,
            read_only: None,
            wal: Some(true),
            foreign_keys: None,
            busy_timeout_ms: None,
            read_pool_size: Some(1),
            int64_mode: None,
            encryption_key: None,
        };

        // Window A opens the database; Window B cannot delete it while open.
        let db_a = open(&ctx_a, options())?;
        db_a.execute("CREATE TABLE items (id INTEGER PRIMARY KEY)".into(), None)?;
        let sqlite_b = Sqlite::init(&ctx_b).map_err(|_| SqlError::io())?;
        let busy_err = sqlite_b
            .delete_database("shared-window.sqlite".into(), None)
            .expect_err("second window must get busy while first holds DB lease");
        assert_eq!(busy_err.code(), "busy");

        // A same-named database in a different directory is independent and deletable.
        let db_other = open(&ctx_other, options())?;
        db_other.dispose()?;
        drop(db_other);
        let sqlite_other = Sqlite::init(&ctx_other).map_err(|_| SqlError::io())?;
        sqlite_other.delete_database("shared-window.sqlite".into(), None)?;

        // Once Window A closes and drops its handle, Window B can delete DB + WAL/SHM sidecars.
        db_a.dispose()?;
        drop(db_a);
        sqlite_b.delete_database("shared-window.sqlite".into(), None)?;
        let db_path = path(&ctx_b, "shared-window.sqlite", None)?;
        assert!(!db_path.exists());
        Ok(())
    }

    #[test]
    fn two_opens_on_same_canonical_path_share_worker_and_check_options() -> Result<(), SqlError> {
        let dir = tempfile::tempdir().map_err(|_| SqlError::io())?;
        let ctx_a = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(dir.path()).map_err(|_| SqlError::io())?,
            |_| false,
        );
        let ctx_b = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(dir.path()).map_err(|_| SqlError::io())?,
            |_| false,
        );
        let opts = |read_only: bool| OpenOptions {
            name: "shared-pool.sqlite".into(),
            scope: None,
            read_only: Some(read_only),
            wal: Some(true),
            foreign_keys: None,
            busy_timeout_ms: None,
            read_pool_size: Some(1),
            int64_mode: None,
            encryption_key: None,
        };

        let db_a = open(&ctx_a, opts(false))?;
        let db_b = open(&ctx_b, opts(false))?;
        assert!(Arc::ptr_eq(&db_a.active_worker()?, &db_b.active_worker()?));

        let mismatch = open(&ctx_b, opts(true)).err().map(|error| error.code());
        assert_eq!(mismatch, Some("mismatch"));

        db_a.execute("CREATE TABLE items (id INTEGER PRIMARY KEY)".into(), None)?;
        db_a.dispose()?;
        assert_eq!(
            db_a.execute("SELECT 1".into(), None)
                .err()
                .map(|e| e.code()),
            Some("closed")
        );
        // Window B keeps working after Window A disposes its handle.
        assert_eq!(
            db_b.query("SELECT count(*) FROM items".into(), None)?.len(),
            1
        );

        let sqlite_a = Sqlite::init(&ctx_a).map_err(|_| SqlError::io())?;
        assert_eq!(
            sqlite_a
                .delete_database("shared-pool.sqlite".into(), None)
                .err()
                .map(|e| e.code()),
            Some("busy")
        );

        db_b.dispose()?;
        sqlite_a.delete_database("shared-pool.sqlite".into(), None)?;
        Ok(())
    }

    #[test]
    fn query_enforces_row_and_byte_caps() -> Result<(), SqlError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, body TEXT);
             INSERT INTO t (body) VALUES ('aaaa'), ('bbbb'), ('cccc'), ('dddd');",
        )?;

        // Row cap enforcement
        let ok = query(
            &conn,
            "SELECT id, body FROM t",
            Params::default(),
            IntMode::Number,
            false,
            4,
            4096,
        )?
        .unwrap_or_default();
        assert_eq!(ok.len(), 4);
        let too_many_rows = query(
            &conn,
            "SELECT id, body FROM t",
            Params::default(),
            IntMode::Number,
            false,
            3,
            4096,
        );
        assert_eq!(too_many_rows.err().map(|e| e.code()), Some("too-large"));

        // Byte cap enforcement
        let too_many_bytes = query(
            &conn,
            "SELECT id, body FROM t",
            Params::default(),
            IntMode::Number,
            false,
            100,
            32,
        );
        assert_eq!(too_many_bytes.err().map(|e| e.code()), Some("too-large"));
        Ok(())
    }

    #[test]
    fn reserved_sidecar_suffixes_are_rejected_and_independent_dbs_survive_reopen()
    -> Result<(), SqlError> {
        let dir = tempfile::tempdir().map_err(|_| SqlError::io())?;
        let make_ctx = || -> Result<PluginContext, SqlError> {
            Ok(PluginContext::new_unhosted(
                impasto::Runtime::default(),
                impasto::AppPaths::isolated(dir.path()).map_err(|_| SqlError::io())?,
                |_| false,
            ))
        };
        let ctx_a = make_ctx()?;
        let ctx_b = make_ctx()?;
        let sqlite_b = Sqlite::init(&ctx_b).map_err(|_| SqlError::io())?;
        let opts = |name: &str| OpenOptions {
            name: name.into(),
            scope: None,
            read_only: None,
            wal: Some(true),
            foreign_keys: None,
            busy_timeout_ms: None,
            read_pool_size: Some(1),
            int64_mode: None,
            encryption_key: None,
        };

        for reserved in [
            "alpha-wal",
            "alpha-WAL",
            "alpha-shm",
            "alpha-SHM",
            "alpha-journal",
            "alpha-Journal",
            "sub/beta-wal",
        ] {
            assert_eq!(
                path(&ctx_a, reserved, None).err().map(|e| e.code()),
                Some("mismatch"),
                "path() must reject {reserved}"
            );
            assert_eq!(
                open(&ctx_a, opts(reserved)).err().map(|e| e.code()),
                Some("mismatch"),
                "open() must reject {reserved}"
            );
            assert_eq!(
                sqlite_b
                    .delete_database(reserved.into(), None)
                    .err()
                    .map(|e| e.code()),
                Some("mismatch"),
                "delete_database() must reject {reserved}"
            );
        }

        // Independent databases alpha and beta survive close, reopen, and fresh context reads.
        let db_alpha = open(&ctx_a, opts("alpha"))?;
        db_alpha.execute("CREATE TABLE items (value TEXT NOT NULL)".into(), None)?;
        db_alpha.execute("INSERT INTO items VALUES ('alpha-row')".into(), None)?;
        db_alpha.dispose()?;
        drop(db_alpha);

        let db_beta = open(&ctx_a, opts("beta"))?;
        db_beta.execute("CREATE TABLE items (value TEXT NOT NULL)".into(), None)?;
        db_beta.execute("INSERT INTO items VALUES ('beta-row')".into(), None)?;
        db_beta.dispose()?;
        drop(db_beta);

        sqlite_b.delete_database("alpha".into(), None)?;
        let ctx_reopen = make_ctx()?;
        let reopened_beta = open(&ctx_reopen, opts("beta"))?;
        let rows = reopened_beta.query("SELECT value FROM items".into(), None)?;
        assert_eq!(rows.len(), 1);
        reopened_beta.dispose()?;
        drop(reopened_beta);

        // Fresh direct connection confirms on-disk persistence after all handles close.
        let beta_file = path(&ctx_reopen, "beta", None)?;
        let conn = Connection::open_with_flags(&beta_file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let value: String = conn.query_row("SELECT value FROM items", [], |row| row.get(0))?;
        assert_eq!(value, "beta-row");
        drop(conn);

        // Legacy SQLite database sitting at a companion path blocks delete_database before removal.
        let legacy_file = path(&ctx_reopen, "legacy", None)?;
        let legacy_conn = Connection::open(&legacy_file)?;
        legacy_conn.execute_batch("CREATE TABLE t (id INTEGER); INSERT INTO t VALUES (1);")?;
        drop(legacy_conn);
        let legacy_wal = PathBuf::from(format!("{}-wal", legacy_file.display()));
        let legacy_wal_conn = Connection::open(&legacy_wal)?;
        legacy_wal_conn
            .execute_batch("CREATE TABLE keep (id INTEGER); INSERT INTO keep VALUES (99);")?;
        drop(legacy_wal_conn);

        assert_eq!(
            sqlite_b
                .delete_database("legacy".into(), None)
                .err()
                .map(|e| e.code()),
            Some("mismatch")
        );
        assert!(legacy_file.exists());
        assert!(legacy_wal.exists());
        let check_wal = Connection::open_with_flags(&legacy_wal, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(
            check_wal.query_row("SELECT id FROM keep", [], |row| row.get::<_, i64>(0))?,
            99
        );
        drop(check_wal);
        sqlite_b.delete_database("beta".into(), None)?;
        Ok(())
    }

    #[test]
    fn last_handle_dispose_concurrent_with_profile_mismatch_does_not_deadlock()
    -> Result<(), SqlError> {
        use std::sync::{Barrier, mpsc};

        for (reopen_read_only, reopen_wal) in [(true, true), (false, false)] {
            let dir = tempfile::tempdir().map_err(|_| SqlError::io())?;
            let ctx_a = PluginContext::new_unhosted(
                impasto::Runtime::default(),
                impasto::AppPaths::isolated(dir.path()).map_err(|_| SqlError::io())?,
                |_| false,
            );
            let ctx_b = PluginContext::new_unhosted(
                impasto::Runtime::default(),
                impasto::AppPaths::isolated(dir.path()).map_err(|_| SqlError::io())?,
                |_| false,
            );
            let opts_a = OpenOptions {
                name: "dispose-race.sqlite".into(),
                scope: None,
                read_only: Some(false),
                wal: Some(true),
                foreign_keys: None,
                busy_timeout_ms: None,
                read_pool_size: Some(1),
                int64_mode: None,
                encryption_key: None,
            };
            let opts_b = OpenOptions {
                name: "dispose-race.sqlite".into(),
                scope: None,
                read_only: Some(reopen_read_only),
                wal: Some(reopen_wal),
                foreign_keys: None,
                busy_timeout_ms: None,
                read_pool_size: Some(1),
                int64_mode: None,
                encryption_key: None,
            };

            let db_a = open(&ctx_a, opts_a)?;
            let target = canonicalize_target(&path(&ctx_b, "dispose-race.sqlite", None)?)
                .map_err(|_| SqlError::io())?;
            let keys = canonical_group(&target)?;
            let profile_b = OpenProfile::from_options(&opts_b);

            let barrier = Arc::new(Barrier::new(2));
            let (upgraded_tx, upgraded_rx) = mpsc::channel();
            let (disposed_tx, disposed_rx) = mpsc::channel();
            let (result_tx, result_rx) = mpsc::channel();

            let b_barrier = Arc::clone(&barrier);
            let reopen_thread = std::thread::spawn(move || {
                b_barrier.wait();
                let res = acquire_open_slot_with_hook(&keys, &profile_b, || {
                    upgraded_tx.send(()).expect("signal upgraded");
                    disposed_rx
                        .recv_timeout(Duration::from_secs(3))
                        .expect("wait for window A dispose");
                });
                let _ = result_tx.send(res.err().map(|e| e.code()));
            });

            barrier.wait();
            upgraded_rx
                .recv_timeout(Duration::from_secs(3))
                .expect("wait for window B upgrade");
            // Drop Window A's handle so Window B holds the final Arc<Worker>.
            db_a.dispose()?;
            drop(db_a);
            disposed_tx.send(()).expect("signal disposed");

            let code = result_rx
                .recv_timeout(Duration::from_secs(3))
                .expect("concurrent dispose + profile mismatch must not deadlock");
            reopen_thread.join().expect("join reopen thread");
            assert_eq!(code, Some("mismatch"));

            // Database must now be cleanly reopenable with the new profile and deletable afterwards.
            let reopened = open(&ctx_b, opts_b)?;
            reopened.dispose()?;
            drop(reopened);
            Sqlite::init(&ctx_b)
                .map_err(|_| SqlError::io())?
                .delete_database("dispose-race.sqlite".into(), None)?;
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn four_path_group_lease_blocks_symlink_alias_conflicts() -> Result<(), SqlError> {
        let dir = tempfile::tempdir().map_err(|_| SqlError::io())?;
        let ctx_a = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(dir.path()).map_err(|_| SqlError::io())?,
            |_| false,
        );
        let ctx_b = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(dir.path()).map_err(|_| SqlError::io())?,
            |_| false,
        );
        let sqlite_b = Sqlite::init(&ctx_b).map_err(|_| SqlError::io())?;
        let opts = |name: &str| OpenOptions {
            name: name.into(),
            scope: None,
            read_only: None,
            wal: Some(true),
            foreign_keys: None,
            busy_timeout_ms: None,
            read_pool_size: Some(1),
            int64_mode: None,
            encryption_key: None,
        };

        let real_root = path(&ctx_a, "real/gamma", None)?
            .parent()
            .ok_or_else(SqlError::scope)?
            .to_path_buf();
        std::fs::create_dir_all(&real_root).map_err(|_| SqlError::io())?;
        let link_root = real_root
            .parent()
            .ok_or_else(SqlError::scope)?
            .join("alias");
        std::os::unix::fs::symlink(&real_root, &link_root).map_err(|_| SqlError::io())?;

        // Open via real path; symlink alias shares gamma and cannot delete it while open.
        let db_real = open(&ctx_a, opts("real/gamma"))?;
        let db_alias = open(&ctx_b, opts("alias/gamma"))?;
        assert!(Arc::ptr_eq(
            &db_real.active_worker()?,
            &db_alias.active_worker()?
        ));
        assert_eq!(
            sqlite_b
                .delete_database("alias/gamma".into(), None)
                .err()
                .map(|e| e.code()),
            Some("busy")
        );
        assert_eq!(
            sqlite_b
                .delete_database("alias/gamma-wal".into(), None)
                .err()
                .map(|e| e.code()),
            Some("mismatch")
        );
        db_real.dispose()?;
        drop(db_real);
        // Still busy while the second handle sharing the worker remains open.
        assert_eq!(
            sqlite_b
                .delete_database("real/gamma".into(), None)
                .err()
                .map(|e| e.code()),
            Some("busy")
        );
        db_alias.dispose()?;
        drop(db_alias);
        sqlite_b.delete_database("alias/gamma".into(), None)?;

        // Intra-group symlink alias (delta-wal -> delta) must be rejected before touching files.
        let delta_path = real_root.join("delta");
        std::fs::write(&delta_path, b"keep").map_err(|_| SqlError::io())?;
        std::os::unix::fs::symlink(&delta_path, real_root.join("delta-wal"))
            .map_err(|_| SqlError::io())?;
        assert_eq!(
            sqlite_b
                .delete_database("real/delta".into(), None)
                .err()
                .map(|e| e.code()),
            Some("outside-scope")
        );
        assert_eq!(
            std::fs::read(&delta_path).map_err(|_| SqlError::io())?,
            b"keep"
        );

        // File-level symlink (without a reserved suffix name) pointing to a closed *-wal target
        // must be rejected on open & delete; canonical target suffix guard also rejects *-wal.
        let other_wal = real_root.join("other-wal");
        let other_wal_conn = Connection::open(&other_wal)?;
        other_wal_conn.execute_batch(
            "CREATE TABLE keep (v TEXT NOT NULL); INSERT INTO keep VALUES ('intact');",
        )?;
        drop(other_wal_conn);
        let wal_alias = real_root.join("wal-alias");
        std::os::unix::fs::symlink(&other_wal, &wal_alias).map_err(|_| SqlError::io())?;
        assert_eq!(
            ensure_target_name_not_reserved(&other_wal)
                .err()
                .map(|e| e.code()),
            Some("mismatch")
        );
        assert_eq!(
            open(&ctx_a, opts("real/wal-alias")).err().map(|e| e.code()),
            Some("outside-scope")
        );
        assert_eq!(
            sqlite_b
                .delete_database("real/wal-alias".into(), None)
                .err()
                .map(|e| e.code()),
            Some("outside-scope")
        );
        let verify_other_wal =
            Connection::open_with_flags(&other_wal, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(
            verify_other_wal.query_row("SELECT v FROM keep", [], |row| row.get::<_, String>(0))?,
            "intact"
        );
        Ok(())
    }

    #[test]
    fn opening_missing_or_empty_db_protects_legacy_standalone_wal_across_restarts()
    -> Result<(), SqlError> {
        let dir = tempfile::tempdir().map_err(|_| SqlError::io())?;
        let make_ctx = || -> Result<PluginContext, SqlError> {
            Ok(PluginContext::new_unhosted(
                impasto::Runtime::default(),
                impasto::AppPaths::isolated(dir.path()).map_err(|_| SqlError::io())?,
                |_| false,
            ))
        };
        let opts = |name: &str| OpenOptions {
            name: name.into(),
            scope: None,
            read_only: None,
            wal: Some(true),
            foreign_keys: None,
            busy_timeout_ms: None,
            read_pool_size: Some(1),
            int64_mode: None,
            encryption_key: None,
        };

        let ctx_a = make_ctx()?;
        let legacy_file = path(&ctx_a, "legacy", None)?;
        std::fs::create_dir_all(legacy_file.parent().ok_or_else(SqlError::scope)?)
            .map_err(|_| SqlError::io())?;
        let legacy_wal = PathBuf::from(format!("{}-wal", legacy_file.display()));
        let conn = Connection::open(&legacy_wal)?;
        conn.execute_batch(
            "CREATE TABLE notes (body TEXT NOT NULL); INSERT INTO notes VALUES ('keep-me');",
        )?;
        drop(conn);

        // Case 1: main file does not exist yet.
        assert_eq!(
            open(&ctx_a, opts("legacy")).err().map(|e| e.code()),
            Some("mismatch")
        );
        assert!(!legacy_file.exists());
        assert!(legacy_wal.exists());

        // Case 2: main file exists but is zero bytes (simulating truncated/newly created file).
        std::fs::write(&legacy_file, b"").map_err(|_| SqlError::io())?;
        let ctx_restarted = make_ctx()?;
        assert_eq!(
            open(&ctx_restarted, opts("legacy")).err().map(|e| e.code()),
            Some("mismatch")
        );
        assert!(legacy_wal.exists());

        let verify = Connection::open_with_flags(&legacy_wal, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(
            verify.query_row("SELECT body FROM notes", [], |row| row.get::<_, String>(0))?,
            "keep-me"
        );
        Ok(())
    }

    #[test]
    fn opening_non_empty_db_protects_legacy_standalone_sidecars() -> Result<(), SqlError> {
        let dir = tempfile::tempdir().map_err(|_| SqlError::io())?;
        let ctx = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(dir.path()).map_err(|_| SqlError::io())?,
            |_| false,
        );
        let opts = |name: &str| OpenOptions {
            name: name.into(),
            scope: None,
            read_only: None,
            wal: Some(true),
            foreign_keys: None,
            busy_timeout_ms: None,
            read_pool_size: Some(1),
            int64_mode: None,
            encryption_key: None,
        };

        let legacy_file = path(&ctx, "legacy", None)?;
        std::fs::create_dir_all(legacy_file.parent().ok_or_else(SqlError::scope)?)
            .map_err(|_| SqlError::io())?;
        let main_conn = Connection::open(&legacy_file)?;
        main_conn.execute_batch(
            "CREATE TABLE main_notes (body TEXT NOT NULL); INSERT INTO main_notes VALUES ('main-intact');",
        )?;
        drop(main_conn);
        assert!(
            std::fs::metadata(&legacy_file)
                .map_err(|_| SqlError::io())?
                .len()
                > 0
        );

        for suffix in ["-wal", "-shm", "-journal"] {
            let sidecar_path = PathBuf::from(format!("{}{suffix}", legacy_file.display()));
            let sidecar_conn = Connection::open(&sidecar_path)?;
            sidecar_conn.execute_batch(&format!(
                "CREATE TABLE sidecar_notes (body TEXT NOT NULL); INSERT INTO sidecar_notes VALUES ('keep{suffix}');"
            ))?;
            drop(sidecar_conn);

            assert_eq!(
                open(&ctx, opts("legacy")).err().map(|e| e.code()),
                Some("mismatch"),
                "non-empty main DB must refuse to open beside standalone {suffix}"
            );

            // Verify the standalone sidecar DB first while it is still at its original path.
            let verify_sidecar =
                Connection::open_with_flags(&sidecar_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            assert_eq!(
                verify_sidecar.query_row("SELECT body FROM sidecar_notes", [], |row| {
                    row.get::<_, String>(0)
                })?,
                format!("keep{suffix}")
            );
            drop(verify_sidecar);

            // Temporarily move the standalone sidecar aside so SQLite does not try to treat
            // an independent -journal/-wal/-shm DB as a recovery file when verifying main.
            let parked_sidecar = PathBuf::from(format!("{}.parked", sidecar_path.display()));
            std::fs::rename(&sidecar_path, &parked_sidecar).map_err(|_| SqlError::io())?;
            let verify_main =
                Connection::open_with_flags(&legacy_file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            assert_eq!(
                verify_main.query_row("SELECT body FROM main_notes", [], |row| {
                    row.get::<_, String>(0)
                })?,
                "main-intact"
            );
            drop(verify_main);

            std::fs::remove_file(&parked_sidecar).map_err(|_| SqlError::io())?;
        }
        Ok(())
    }
}
