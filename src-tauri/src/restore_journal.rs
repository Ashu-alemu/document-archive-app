//! Dormant, crash-safe restore journal model. Restore remains disabled and this module is
//! intentionally not connected to commands or startup.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

pub const JOURNAL_VERSION: u32 = 3;
pub const JOURNAL_FILENAME: &str = "restore.journal";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RestoreState {
    Prepared,
    DatabaseDisplaced,
    StorageDisplaced,
    DatabaseInstalled,
    StorageInstalled,
    Installed,
    Validated,
    RolledBack,
    Failed,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OperationIntent {
    None,
    DisplaceDatabase,
    DisplaceStorage,
    InstallDatabase,
    InstallStorage,
    Validate,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RollbackProgress {
    NotStarted,
    DatabaseIntent,
    DatabaseComplete,
    StorageIntent,
    StorageComplete,
    Complete,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct JournalPath(String);

impl JournalPath {
    pub fn new(value: impl Into<String>) -> Result<Self, String> {
        let value = value.into();
        let path = Path::new(&value);
        if value.is_empty()
            || path.is_absolute()
            || path
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err("journal paths must be relative and traversal-free".into());
        }
        Ok(Self(value))
    }
    fn resolve(&self, root: &Path) -> PathBuf {
        root.join(&self.0)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RestoreJournal {
    pub version: u32,
    pub generation: u64,
    pub operation_id: String,
    pub state: RestoreState,
    pub intent: OperationIntent,
    pub rollback_progress: RollbackProgress,
    pub database: JournalPath,
    pub storage: JournalPath,
    pub staged_database: JournalPath,
    pub staged_storage: JournalPath,
    pub rollback_database: JournalPath,
    pub rollback_storage: JournalPath,
    pub displaced_database: JournalPath,
    pub displaced_storage: JournalPath,
    pub database_hash: String,
    pub storage_hash: String,
    pub staged_database_hash: String,
    pub staged_storage_hash: String,
    pub installed_database_hash: String,
    pub installed_storage_hash: String,
}

#[derive(Clone, Debug)]
pub struct ValidatedJournal {
    journal: RestoreJournal,
    root: PathBuf,
}
impl ValidatedJournal {
    pub fn journal(&self) -> &RestoreJournal {
        &self.journal
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryAction {
    ResumeBeforeOperation,
    RecordCompletedOperation,
    RollBack,
    StopManualRecovery,
    Terminal,
}

pub fn validate_operation_id(value: &str) -> Result<(), String> {
    let bytes = value.as_bytes();
    if bytes.len() != 36
        || ![8, 13, 18, 23].iter().all(|i| bytes[*i] == b'-')
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, b)| [8, 13, 18, 23].contains(&i) || b.is_ascii_hexdigit())
    {
        return Err("invalid restore operation identifier".into());
    }
    Ok(())
}

fn validate_model(j: &RestoreJournal, root: &Path) -> Result<(), String> {
    if j.version != JOURNAL_VERSION {
        return Err("unsupported restore journal version".into());
    }
    if j.generation == 0 {
        return Err("journal generation must be positive".into());
    }
    validate_operation_id(&j.operation_id)?;
    let terminal = matches!(
        j.state,
        RestoreState::Validated | RestoreState::RolledBack | RestoreState::Failed
    );
    if terminal && j.intent != OperationIntent::None {
        return Err("terminal journal has an operation intent".into());
    }
    let intent_ok = match j.state {
        RestoreState::Prepared => matches!(
            j.intent,
            OperationIntent::None | OperationIntent::DisplaceDatabase
        ),
        RestoreState::DatabaseDisplaced => matches!(
            j.intent,
            OperationIntent::None | OperationIntent::DisplaceStorage
        ),
        RestoreState::StorageDisplaced => matches!(
            j.intent,
            OperationIntent::None | OperationIntent::InstallDatabase
        ),
        RestoreState::DatabaseInstalled => matches!(
            j.intent,
            OperationIntent::None | OperationIntent::InstallStorage
        ),
        RestoreState::StorageInstalled => matches!(
            j.intent,
            OperationIntent::None | OperationIntent::InstallStorage | OperationIntent::Validate
        ),
        RestoreState::Installed => {
            matches!(j.intent, OperationIntent::None | OperationIntent::Validate)
        }
        RestoreState::Validated | RestoreState::RolledBack | RestoreState::Failed => {
            j.intent == OperationIntent::None
        }
    };
    if !intent_ok {
        return Err("operation intent is invalid for journal state".into());
    }
    if j.state == RestoreState::RolledBack && j.rollback_progress != RollbackProgress::Complete {
        return Err("rolled_back requires complete rollback progress".into());
    }
    if j.state != RestoreState::RolledBack && j.rollback_progress == RollbackProgress::Complete {
        return Err("complete rollback requires rolled_back state".into());
    }
    let hashes = [
        &j.database_hash,
        &j.storage_hash,
        &j.staged_database_hash,
        &j.staged_storage_hash,
        &j.installed_database_hash,
        &j.installed_storage_hash,
    ];
    if hashes
        .iter()
        .any(|h| h.len() != 64 || !h.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return Err("journal contains malformed hashes".into());
    }
    let paths = [
        &j.database,
        &j.storage,
        &j.staged_database,
        &j.staged_storage,
        &j.rollback_database,
        &j.rollback_storage,
        &j.displaced_database,
        &j.displaced_storage,
    ];
    let mut resolved = Vec::new();
    if root.is_symlink() {
        return Err("journal root cannot be a symlink".into());
    }
    for p in paths {
        let resolved_path = p.resolve(root);
        if !resolved_path.starts_with(root)
            || resolved.iter().any(|x: &PathBuf| x == &resolved_path)
        {
            return Err("journal contains an unsafe or duplicate path".into());
        }
        let mut current = root.to_path_buf();
        for component in resolved_path
            .strip_prefix(root)
            .map_err(|_| "journal path is outside root")?
            .components()
        {
            current.push(component);
            if current.exists()
                && fs::symlink_metadata(&current)
                    .map_err(|e| e.to_string())?
                    .file_type()
                    .is_symlink()
            {
                return Err("journal path contains a symlink component".into());
            }
        }
        resolved.push(resolved_path);
    }
    Ok(())
}

pub fn validate_journal_file(path: &Path, root: &Path) -> Result<(), String> {
    if path != root.join(JOURNAL_FILENAME) {
        return Err("unexpected restore journal path".into());
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|e| format!("unable to inspect restore journal: {e}"))?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("restore journal must be a regular non-symlink file".into());
    }
    Ok(())
}

fn hash_file(path: &Path) -> Result<String, String> {
    let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !m.is_file() || m.file_type().is_symlink() {
        return Err("expected a regular file".into());
    }
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = [0_u8; 8192];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

fn hash_tree(path: &Path) -> Result<String, String> {
    let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if m.file_type().is_symlink() {
        return Err("symbolic links are not allowed".into());
    }
    if m.is_file() {
        return hash_file(path);
    }
    if !m.is_dir() {
        return Err("expected a regular directory".into());
    }
    let mut entries = Vec::new();
    for item in fs::read_dir(path).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        entries.push((
            item.file_name().to_string_lossy().into_owned(),
            hash_tree(&item.path())?,
        ));
    }
    entries.sort();
    let mut h = Sha256::new();
    for (name, hash) in entries {
        h.update(name.as_bytes());
        h.update([0]);
        h.update(hash.as_bytes());
        h.update([0]);
    }
    Ok(hex::encode(h.finalize()))
}

fn originals_ok(j: &RestoreJournal, root: &Path) -> Result<(), String> {
    if hash_file(&j.rollback_database.resolve(root))? != j.database_hash
        || hash_tree(&j.rollback_storage.resolve(root))? != j.storage_hash
    {
        return Err("original rollback copies do not match journal".into());
    }
    Ok(())
}

fn installed_ok(j: &RestoreJournal, root: &Path) -> bool {
    hash_file(&j.database.resolve(root)).ok().as_deref() == Some(j.installed_database_hash.as_str())
        && hash_tree(&j.storage.resolve(root)).ok().as_deref()
            == Some(j.installed_storage_hash.as_str())
}

fn displaced_ok(j: &RestoreJournal, root: &Path) -> bool {
    j.displaced_database.resolve(root).is_file() && j.displaced_storage.resolve(root).is_dir()
}

pub fn verify_filesystem(v: &ValidatedJournal) -> Result<(), String> {
    originals_ok(&v.journal, &v.root)
}

pub fn recovery_action(v: &ValidatedJournal) -> Result<RecoveryAction, String> {
    let j = &v.journal;
    let root = &v.root;
    if matches!(
        j.state,
        RestoreState::Validated | RestoreState::RolledBack | RestoreState::Failed
    ) {
        return Ok(RecoveryAction::Terminal);
    }
    originals_ok(j, root)?;
    if j.rollback_progress != RollbackProgress::NotStarted {
        if !matches!(
            j.state,
            RestoreState::DatabaseDisplaced
                | RestoreState::StorageDisplaced
                | RestoreState::DatabaseInstalled
                | RestoreState::StorageInstalled
                | RestoreState::Installed
        ) || !displaced_ok(j, root)
        {
            return Ok(RecoveryAction::StopManualRecovery);
        }
        return Ok(RecoveryAction::RollBack);
    }
    let db = j.database.resolve(root);
    let storage = j.storage.resolve(root);
    let sdb = j.staged_database.resolve(root);
    let ss = j.staged_storage.resolve(root);
    let ddb = j.displaced_database.resolve(root);
    let ds = j.displaced_storage.resolve(root);
    match (j.state, j.intent) {
        (RestoreState::Prepared, OperationIntent::DisplaceDatabase)
            if db.is_file()
                && storage.is_dir()
                && sdb.is_file()
                && ss.is_dir()
                && !ddb.exists() =>
        {
            Ok(RecoveryAction::ResumeBeforeOperation)
        }
        (RestoreState::Prepared, OperationIntent::DisplaceDatabase)
            if !db.exists() && ddb.is_file() && storage.is_dir() =>
        {
            Ok(RecoveryAction::RecordCompletedOperation)
        }
        (RestoreState::DatabaseDisplaced, OperationIntent::DisplaceStorage)
            if !db.exists() && storage.is_dir() && ddb.is_file() && !ds.exists() =>
        {
            Ok(RecoveryAction::ResumeBeforeOperation)
        }
        (RestoreState::DatabaseDisplaced, OperationIntent::DisplaceStorage)
            if !db.exists() && !storage.exists() && ddb.is_file() && ds.is_dir() =>
        {
            Ok(RecoveryAction::RecordCompletedOperation)
        }
        (RestoreState::StorageDisplaced, OperationIntent::InstallDatabase)
            if !db.exists()
                && !storage.exists()
                && sdb.is_file()
                && ss.is_dir()
                && displaced_ok(j, root) =>
        {
            Ok(RecoveryAction::ResumeBeforeOperation)
        }
        (RestoreState::StorageDisplaced, OperationIntent::InstallDatabase)
            if db.is_file()
                && !storage.exists()
                && hash_file(&db).ok().as_deref() == Some(j.installed_database_hash.as_str())
                && !sdb.exists()
                && ss.is_dir()
                && displaced_ok(j, root) =>
        {
            Ok(RecoveryAction::RecordCompletedOperation)
        }
        (RestoreState::DatabaseInstalled, OperationIntent::InstallStorage)
            if installed_ok(j, root)
                && !storage.exists()
                && ss.is_dir()
                && displaced_ok(j, root) =>
        {
            Ok(RecoveryAction::ResumeBeforeOperation)
        }
        (RestoreState::DatabaseInstalled, OperationIntent::InstallStorage)
            if installed_ok(j, root)
                && storage.is_dir()
                && installed_ok(j, root)
                && !ss.exists()
                && displaced_ok(j, root) =>
        {
            Ok(RecoveryAction::RecordCompletedOperation)
        }
        (RestoreState::StorageInstalled | RestoreState::Installed, OperationIntent::Validate)
            if installed_ok(j, root) =>
        {
            Ok(RecoveryAction::RecordCompletedOperation)
        }
        (_, OperationIntent::None) => recovery_without_intent(j, root),
        _ => Ok(RecoveryAction::StopManualRecovery),
    }
}

fn recovery_without_intent(j: &RestoreJournal, root: &Path) -> Result<RecoveryAction, String> {
    if matches!(
        j.state,
        RestoreState::StorageInstalled | RestoreState::Installed
    ) && installed_ok(j, root)
    {
        return Ok(RecoveryAction::ResumeBeforeOperation);
    }
    if matches!(j.state, RestoreState::DatabaseInstalled) && installed_ok(j, root) {
        return Ok(RecoveryAction::ResumeBeforeOperation);
    }
    Ok(RecoveryAction::StopManualRecovery)
}

fn valid_completion(state: RestoreState, intent: OperationIntent, next: RestoreState) -> bool {
    matches!(
        (state, intent, next),
        (
            RestoreState::Prepared,
            OperationIntent::DisplaceDatabase,
            RestoreState::DatabaseDisplaced
        ) | (
            RestoreState::DatabaseDisplaced,
            OperationIntent::DisplaceStorage,
            RestoreState::StorageDisplaced
        ) | (
            RestoreState::StorageDisplaced,
            OperationIntent::InstallDatabase,
            RestoreState::DatabaseInstalled
        ) | (
            RestoreState::DatabaseInstalled,
            OperationIntent::InstallStorage,
            RestoreState::StorageInstalled | RestoreState::Installed
        ) | (
            RestoreState::Installed,
            OperationIntent::Validate,
            RestoreState::Validated
        ) | (
            RestoreState::StorageInstalled,
            OperationIntent::Validate,
            RestoreState::Validated
        )
    )
}

fn valid_state_transition(from: RestoreState, to: RestoreState) -> bool {
    matches!(
        (from, to),
        (
            RestoreState::Prepared,
            RestoreState::DatabaseDisplaced | RestoreState::Failed
        ) | (
            RestoreState::DatabaseDisplaced,
            RestoreState::StorageDisplaced | RestoreState::Failed
        ) | (
            RestoreState::StorageDisplaced,
            RestoreState::DatabaseInstalled | RestoreState::Failed
        ) | (
            RestoreState::DatabaseInstalled,
            RestoreState::StorageInstalled | RestoreState::Installed | RestoreState::Failed
        ) | (
            RestoreState::StorageInstalled,
            RestoreState::Installed | RestoreState::Validated | RestoreState::Failed
        ) | (
            RestoreState::Installed,
            RestoreState::Validated | RestoreState::Failed
        )
    )
}

fn lock_path(path: &Path) -> PathBuf {
    path.with_extension("journal.lock")
}
struct Lock(PathBuf);
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn acquire_lock(path: &Path) -> Result<Lock, String> {
    let lock = lock_path(path);
    fs::File::create_new(&lock).map_err(|_| "journal is locked or has a stale lock".to_string())?;
    Ok(Lock(lock))
}

fn persist(
    path: &Path,
    next: &RestoreJournal,
    expected: Option<u64>,
) -> Result<ValidatedJournal, String> {
    let root = path
        .parent()
        .ok_or_else(|| "journal has no parent".to_string())?;
    if path != root.join(JOURNAL_FILENAME) {
        return Err("journal path is not canonical".into());
    }
    let _lock = acquire_lock(path)?;
    if let Some(expected_generation) = expected {
        let current = load_journal(path, root)?;
        if current.journal.generation != expected_generation {
            return Err("stale journal generation".into());
        }
    } else if path.exists() {
        return Err("refusing to overwrite an existing journal".into());
    }
    validate_model(next, root)?;
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let temporary = path.with_extension("journal.part");
    let bytes = serde_json::to_vec_pretty(next).map_err(|e| e.to_string())?;
    let mut f = fs::File::create_new(&temporary).map_err(|e| e.to_string())?;
    f.write_all(&bytes).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    fs::rename(&temporary, path).map_err(|e| e.to_string())?;
    fs::File::open(root)
        .and_then(|d| d.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(ValidatedJournal {
        journal: next.clone(),
        root: root.to_path_buf(),
    })
}

pub fn load_journal(path: &Path, root: &Path) -> Result<ValidatedJournal, String> {
    validate_journal_file(path, root)?;
    let bytes = fs::read(path).map_err(|e| format!("unable to read restore journal: {e}"))?;
    let journal: RestoreJournal =
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid restore journal: {e}"))?;
    validate_model(&journal, root)?;
    Ok(ValidatedJournal {
        journal,
        root: root.to_path_buf(),
    })
}

pub fn create_journal(path: &Path, journal: RestoreJournal) -> Result<ValidatedJournal, String> {
    if journal.generation != 1 {
        return Err("new journals must start at generation one".into());
    }
    persist(path, &journal, None)
}

pub fn persist_intent(
    path: &Path,
    current: &ValidatedJournal,
    intent: OperationIntent,
) -> Result<ValidatedJournal, String> {
    if current.journal.intent != OperationIntent::None
        || intent == OperationIntent::None
        || matches!(
            current.journal.state,
            RestoreState::Validated | RestoreState::RolledBack | RestoreState::Failed
        )
    {
        return Err("invalid operation intent".into());
    }
    let mut next = current.journal.clone();
    next.intent = intent;
    next.generation += 1;
    persist(path, &next, Some(current.journal.generation))
}

pub fn persist_transition(
    path: &Path,
    current: &ValidatedJournal,
    next_state: RestoreState,
) -> Result<ValidatedJournal, String> {
    if !valid_state_transition(current.journal.state, next_state)
        || !valid_completion(current.journal.state, current.journal.intent, next_state)
    {
        return Err("invalid journal completion transition".into());
    }
    let mut next = current.journal.clone();
    next.state = next_state;
    next.intent = OperationIntent::None;
    next.generation += 1;
    persist(path, &next, Some(current.journal.generation))
}

pub fn persist_failure(
    path: &Path,
    current: &ValidatedJournal,
) -> Result<ValidatedJournal, String> {
    if current.journal.state == RestoreState::Failed
        || current.journal.state == RestoreState::Validated
        || current.journal.state == RestoreState::RolledBack
    {
        return Err("journal is already terminal".into());
    }
    let mut next = current.journal.clone();
    next.state = RestoreState::Failed;
    next.intent = OperationIntent::None;
    next.generation += 1;
    persist(path, &next, Some(current.journal.generation))
}

pub fn persist_rollback_progress(
    path: &Path,
    current: &ValidatedJournal,
    progress: RollbackProgress,
) -> Result<ValidatedJournal, String> {
    if !matches!(
        current.journal.state,
        RestoreState::DatabaseDisplaced
            | RestoreState::StorageDisplaced
            | RestoreState::DatabaseInstalled
            | RestoreState::StorageInstalled
            | RestoreState::Installed
    ) || current.journal.intent != OperationIntent::None
    {
        return Err("rollback is not valid for this journal state".into());
    }
    let allowed = matches!(
        (current.journal.rollback_progress, progress),
        (
            RollbackProgress::NotStarted,
            RollbackProgress::DatabaseIntent
        ) | (
            RollbackProgress::DatabaseIntent,
            RollbackProgress::DatabaseComplete
        ) | (
            RollbackProgress::DatabaseComplete,
            RollbackProgress::StorageIntent
        ) | (
            RollbackProgress::StorageIntent,
            RollbackProgress::StorageComplete
        ) | (
            RollbackProgress::StorageComplete,
            RollbackProgress::Complete
        )
    );
    if !allowed {
        return Err("invalid rollback progress transition".into());
    }
    let mut next = current.journal.clone();
    next.rollback_progress = progress;
    next.generation += 1;
    if progress == RollbackProgress::Complete {
        next.state = RestoreState::RolledBack;
    }
    persist(path, &next, Some(current.journal.generation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::{Arc, Barrier},
    };
    fn root(label: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("archive-journal-{label}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&p).unwrap();
        p
    }
    fn fixture(label: &str) -> (PathBuf, RestoreJournal) {
        let r = root(label);
        for d in [
            "live/storage",
            "stage/storage",
            "rollback/storage",
            "displaced/storage",
        ] {
            fs::create_dir_all(r.join(d)).unwrap();
        }
        fs::write(r.join("live/documents.db"), b"old-db").unwrap();
        fs::write(r.join("live/storage/old"), b"old-storage").unwrap();
        fs::write(r.join("stage/documents.db"), b"new-db").unwrap();
        fs::write(r.join("stage/storage/new"), b"new-storage").unwrap();
        fs::copy(r.join("live/documents.db"), r.join("rollback/documents.db")).unwrap();
        fs::copy(r.join("live/storage/old"), r.join("rollback/storage/old")).unwrap();
        fs::copy(
            r.join("live/documents.db"),
            r.join("displaced/documents.db"),
        )
        .unwrap();
        fs::copy(r.join("live/storage/old"), r.join("displaced/storage/old")).unwrap();
        let j = RestoreJournal {
            version: JOURNAL_VERSION,
            generation: 1,
            operation_id: "123e4567-e89b-12d3-a456-426614174000".into(),
            state: RestoreState::Prepared,
            intent: OperationIntent::None,
            rollback_progress: RollbackProgress::NotStarted,
            database: JournalPath::new("live/documents.db").unwrap(),
            storage: JournalPath::new("live/storage").unwrap(),
            staged_database: JournalPath::new("stage/documents.db").unwrap(),
            staged_storage: JournalPath::new("stage/storage").unwrap(),
            rollback_database: JournalPath::new("rollback/documents.db").unwrap(),
            rollback_storage: JournalPath::new("rollback/storage").unwrap(),
            displaced_database: JournalPath::new("displaced/documents.db").unwrap(),
            displaced_storage: JournalPath::new("displaced/storage").unwrap(),
            database_hash: hash_file(&r.join("rollback/documents.db")).unwrap(),
            storage_hash: hash_tree(&r.join("rollback/storage")).unwrap(),
            staged_database_hash: hash_file(&r.join("stage/documents.db")).unwrap(),
            staged_storage_hash: hash_tree(&r.join("stage/storage")).unwrap(),
            installed_database_hash: hash_file(&r.join("stage/documents.db")).unwrap(),
            installed_storage_hash: hash_tree(&r.join("stage/storage")).unwrap(),
        };
        (r, j)
    }
    #[test]
    fn validated_loading_rejects_corrupt_v1_and_truncated_journals() {
        let (r, j) = fixture("load");
        let p = r.join(JOURNAL_FILENAME);
        fs::write(&p, b"{\"version\":1}").unwrap();
        assert!(load_journal(&p, &r).is_err());
        fs::write(&p, serde_json::to_vec(&j).unwrap()).unwrap();
        assert!(load_journal(&p, &r).is_ok());
        fs::write(&p, b"{truncated").unwrap();
        assert!(load_journal(&p, &r).is_err());
        let _ = fs::remove_dir_all(r);
    }
    #[test]
    fn intents_distinguish_before_and_after_operation() {
        let (r, j) = fixture("intent");
        let p = r.join(JOURNAL_FILENAME);
        fs::remove_file(r.join("displaced/documents.db")).unwrap();
        let v = create_journal(&p, j).unwrap();
        let v = persist_intent(&p, &v, OperationIntent::DisplaceDatabase).unwrap();
        assert_eq!(
            recovery_action(&v).unwrap(),
            RecoveryAction::ResumeBeforeOperation
        );
        fs::remove_file(r.join("live/documents.db")).unwrap();
        fs::copy(
            r.join("rollback/documents.db"),
            r.join("displaced/documents.db"),
        )
        .unwrap();
        assert_eq!(
            recovery_action(&v).unwrap(),
            RecoveryAction::RecordCompletedOperation
        );
        fs::remove_file(r.join("displaced/documents.db")).unwrap();
        assert_eq!(
            recovery_action(&v).unwrap(),
            RecoveryAction::StopManualRecovery
        );
        let _ = fs::remove_dir_all(r);
    }
    #[test]
    fn rollback_always_precedes_installation_and_progress_is_durable() {
        let (r, j) = fixture("rollback");
        let p = r.join(JOURNAL_FILENAME);
        let mut v = create_journal(&p, j).unwrap();
        v = persist_transition(
            &p,
            &persist_intent(&p, &v, OperationIntent::DisplaceDatabase).unwrap(),
            RestoreState::DatabaseDisplaced,
        )
        .unwrap();
        let mut current = v;
        for progress in [
            RollbackProgress::DatabaseIntent,
            RollbackProgress::DatabaseComplete,
            RollbackProgress::StorageIntent,
            RollbackProgress::StorageComplete,
        ] {
            current = persist_rollback_progress(&p, &current, progress).unwrap();
            assert_eq!(recovery_action(&current).unwrap(), RecoveryAction::RollBack);
        }
        current = persist_rollback_progress(&p, &current, RollbackProgress::Complete).unwrap();
        assert_eq!(recovery_action(&current).unwrap(), RecoveryAction::Terminal);
        let _ = fs::remove_dir_all(r);
    }
    #[test]
    fn installed_hashes_are_used_after_staged_files_disappear() {
        let (r, j) = fixture("installed");
        let p = r.join(JOURNAL_FILENAME);
        let mut v = create_journal(&p, j).unwrap();
        v = persist_transition(
            &p,
            &persist_intent(&p, &v, OperationIntent::DisplaceDatabase).unwrap(),
            RestoreState::DatabaseDisplaced,
        )
        .unwrap();
        v = persist_transition(
            &p,
            &persist_intent(&p, &v, OperationIntent::DisplaceStorage).unwrap(),
            RestoreState::StorageDisplaced,
        )
        .unwrap();
        fs::remove_file(r.join("live/documents.db")).unwrap();
        fs::copy(r.join("stage/documents.db"), r.join("live/documents.db")).unwrap();
        fs::remove_file(r.join("stage/documents.db")).unwrap();
        v = persist_transition(
            &p,
            &persist_intent(&p, &v, OperationIntent::InstallDatabase).unwrap(),
            RestoreState::DatabaseInstalled,
        )
        .unwrap();
        fs::remove_dir_all(r.join("live/storage")).unwrap();
        fs::create_dir_all(r.join("live/storage")).unwrap();
        fs::copy(r.join("stage/storage/new"), r.join("live/storage/new")).unwrap();
        fs::remove_dir_all(r.join("stage/storage")).unwrap();
        assert_eq!(
            recovery_action(&v).unwrap(),
            RecoveryAction::ResumeBeforeOperation
        );
        let _ = fs::remove_dir_all(r);
    }
    #[test]
    fn stale_and_concurrent_writers_are_rejected() {
        let (r, j) = fixture("writers");
        let p = r.join(JOURNAL_FILENAME);
        let v = create_journal(&p, j).unwrap();
        let stale = v.clone();
        let _ = persist_intent(&p, &v, OperationIntent::DisplaceDatabase).unwrap();
        assert!(persist_intent(&p, &stale, OperationIntent::DisplaceDatabase).is_err());
        let (r2, j2) = fixture("concurrent");
        let p2 = r2.join(JOURNAL_FILENAME);
        let v2 = create_journal(&p2, j2).unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let b2 = barrier.clone();
        let v3 = v2.clone();
        let p3 = p2.clone();
        let t = std::thread::spawn(move || {
            b2.wait();
            persist_failure(&p3, &v3).is_ok()
        });
        barrier.wait();
        let other = persist_failure(&p2, &v2).is_ok();
        assert_ne!(other, t.join().unwrap());
        let _ = fs::remove_dir_all(r);
        let _ = fs::remove_dir_all(r2);
    }
    #[test]
    fn canonical_filename_failure_and_terminal_states_are_safe() {
        let (r, j) = fixture("terminal");
        let wrong = r.join("other.journal");
        assert!(create_journal(&wrong, j.clone()).is_err());
        let p = r.join(JOURNAL_FILENAME);
        let mut v = create_journal(&p, j).unwrap();
        v = persist_failure(&p, &v).unwrap();
        assert_eq!(recovery_action(&v).unwrap(), RecoveryAction::Terminal);
        assert!(persist_failure(&p, &v).is_err());
        let _ = fs::remove_dir_all(r);
    }

    #[test]
    fn operation_ids_and_paths_reject_unsafe_values() {
        assert!(validate_operation_id("not-an-id").is_err());
        assert!(JournalPath::new("../escape").is_err());
        assert!(JournalPath::new("/absolute").is_err());
        assert!(JournalPath::new("storage/ok.pdf").is_ok());
    }

    #[test]
    fn mismatched_original_hashes_fail_closed() {
        let (r, mut j) = fixture("hash");
        j.database_hash = "0".repeat(64);
        let p = r.join(JOURNAL_FILENAME);
        let v = create_journal(&p, j).unwrap();
        assert!(verify_filesystem(&v).is_err());
        let _ = fs::remove_dir_all(r);
    }

    #[test]
    fn missing_displaced_objects_stop_recovery() {
        let (r, j) = fixture("missing-displaced");
        let p = r.join(JOURNAL_FILENAME);
        let mut v = create_journal(&p, j).unwrap();
        v = persist_intent(&p, &v, OperationIntent::DisplaceDatabase).unwrap();
        v = persist_transition(&p, &v, RestoreState::DatabaseDisplaced).unwrap();
        fs::remove_file(r.join("displaced/documents.db")).unwrap();
        assert_eq!(
            recovery_action(&v).unwrap(),
            RecoveryAction::StopManualRecovery
        );
        let _ = fs::remove_dir_all(r);
    }

    #[test]
    fn generation_increments_on_each_durable_update() {
        let (r, j) = fixture("generation");
        let p = r.join(JOURNAL_FILENAME);
        let v = create_journal(&p, j).unwrap();
        let v = persist_failure(&p, &v).unwrap();
        assert_eq!(v.journal.generation, 2);
        assert_eq!(load_journal(&p, &r).unwrap().journal.generation, 2);
        let _ = fs::remove_dir_all(r);
    }

    #[test]
    fn rollback_cannot_start_from_prepared_state() {
        let (r, j) = fixture("rollback-invalid");
        let p = r.join(JOURNAL_FILENAME);
        let v = create_journal(&p, j).unwrap();
        assert!(persist_rollback_progress(&p, &v, RollbackProgress::DatabaseIntent).is_err());
        let _ = fs::remove_dir_all(r);
    }
}
