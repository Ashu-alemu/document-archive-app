use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, State};
use std::{fs, io::Write, path::Path};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};

use crate::security::{actor, audit, database_connection, notify_best_effort, require, timestamp, Department, SessionState};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DepartmentMember {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub active: i64,
    pub global_role_id: String,
    pub global_role_name: String,
    pub department_role_id: Option<String>,
    pub department_role_name: Option<String>,
    pub member: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentDepartmentCount {
    pub department_id: String,
    pub department_name: String,
    pub document_count: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnmappedDocumentDepartment {
    pub id: String,
    pub title: String,
    pub original_department: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentDepartmentReport {
    pub total_documents: i64,
    pub mapped_documents: i64,
    pub unmapped_documents: i64,
    pub mapped_by_department: Vec<DocumentDepartmentCount>,
    pub unmapped: Vec<UnmappedDocumentDepartment>,
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 80 && value.chars().all(|character| character.is_ascii_alphanumeric() || character == '-')
}

fn required_name(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 80 || !value.chars().any(char::is_alphanumeric) { return Err("Department names must contain at least one letter or number.".into()); }
    Ok(value.to_string())
}

fn description(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.chars().count() > 240 { return Err("Department descriptions must be 240 characters or fewer.".into()); }
    Ok(value.to_string())
}

fn department(connection: &Connection, department_id: &str) -> Result<Department, String> {
    if !valid_id(department_id) { return Err("Invalid department ID.".into()); }
    connection.query_row("SELECT id, name, description, icon, active, sort_order FROM departments WHERE id = ?", params![department_id], |row| Ok(Department { id: row.get(0)?, name: row.get(1)?, description: row.get(2)?, icon: row.get(3)?, active: row.get(4)?, sort_order: row.get(5)?, logo_data_url: None })).map(|mut value| { value.logo_data_url = None; value }).map_err(|_| "Department not found.".into())
}

fn attach_logo(app: &AppHandle, mut department: Department) -> Result<Department, String> { department.logo_data_url = crate::department_logo_data_url(app, &department.id)?; Ok(department) }

fn logo_extension(path: &Path) -> Result<&'static str, String> {
    match path.extension().and_then(|value| value.to_str()).unwrap_or_default().to_ascii_lowercase().as_str() {
        "png" => Ok("png"), "jpg" => Ok("jpg"), "jpeg" => Ok("jpeg"), "webp" => Ok("webp"), _ => Err("Department logos must be PNG, JPG, JPEG, or WEBP files.".into())
    }
}

fn validate_logo(path: &Path) -> Result<(String, Vec<u8>), String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| format!("Unable to read logo: {error}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() { return Err("Department logo must be a regular file, not a symlink.".into()); }
    if metadata.len() > crate::MAX_DEPARTMENT_LOGO_SIZE { return Err("Department logo exceeds the 5 MB size limit.".into()); }
    let extension = logo_extension(path)?.to_string();
    let bytes = fs::read(path).map_err(|error| format!("Unable to read logo: {error}"))?;
    let valid = match extension.as_str() { "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "jpg" | "jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]), "webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP", _ => false };
    if !valid { return Err("The logo content does not match its file type.".into()); }
    Ok((extension, bytes))
}

fn slug(value: &str) -> String {
    let mut result = String::new();
    for character in value.chars().flat_map(|character| character.to_lowercase()) {
        if character.is_ascii_alphanumeric() { result.push(character); } else if !result.ends_with('-') { result.push('-'); }
    }
    result.trim_matches('-').chars().take(70).collect()
}

fn department_id_for_name(name: &str) -> String {
    let ascii_slug = slug(name);
    if !ascii_slug.is_empty() { return ascii_slug; }
    let digest = Sha256::digest(name.as_bytes());
    format!("department-{}", &hex::encode(digest)[..24])
}

fn manageable_department(connection: &Connection, current: &crate::security::Actor, department_id: &str) -> Result<Department, String> {
    let department = department(connection, department_id.trim())?;
    if current.role == "admin" { return Ok(department); }
    if current.department_role == "department_manager" && current.department_id == department.id && department.active == 1 { return Ok(department); }
    let _ = audit(connection, Some(&current.id), "permission_denied", "department_membership", Some(&department.id), Some("manager_scope_required"));
    Err("Department Managers may manage memberships only in their assigned departments.".into())
}

#[tauri::command]
pub fn list_all_departments(app: AppHandle, state: State<'_, SessionState>, token: String) -> Result<Vec<Department>, String> {
    let connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    require(&current, "admin")?;
    let mut statement = connection.prepare("SELECT id, name, description, icon, active, sort_order FROM departments ORDER BY sort_order, name COLLATE NOCASE").map_err(|error| error.to_string())?;
    let rows = statement.query_map([], |row| Ok(Department { id: row.get(0)?, name: row.get(1)?, description: row.get(2)?, icon: row.get(3)?, active: row.get(4)?, sort_order: row.get(5)?, logo_data_url: None })).map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?.into_iter().map(|department| attach_logo(&app, department)).collect()
}

#[tauri::command]
pub fn list_manageable_departments(app: AppHandle, state: State<'_, SessionState>, token: String) -> Result<Vec<Department>, String> {
    let connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    if current.role == "admin" { return list_all_departments(app, state, token); }
    require(&current, "membership")?;
    let mut statement = connection.prepare("SELECT d.id, d.name, d.description, d.icon, d.active, d.sort_order FROM departments d JOIN department_memberships dm ON dm.department_id = d.id WHERE dm.user_id = ? AND dm.active = 1 AND dm.role_id = 'department_manager' ORDER BY d.sort_order, d.name COLLATE NOCASE").map_err(|error| error.to_string())?;
    let rows = statement.query_map(params![current.id], |row| Ok(Department { id: row.get(0)?, name: row.get(1)?, description: row.get(2)?, icon: row.get(3)?, active: row.get(4)?, sort_order: row.get(5)?, logo_data_url: None })).map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?.into_iter().map(|department| attach_logo(&app, department)).collect()
}

#[tauri::command]
pub fn create_department(app: AppHandle, state: State<'_, SessionState>, token: String, name: String, department_description: String, active: bool) -> Result<Department, String> {
    let connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    require(&current, "admin")?;
    let name = required_name(&name)?;
    let department_description = description(&department_description)?;
    let id = department_id_for_name(&name);
    if !valid_id(&id) || id.is_empty() { return Err("Department name must contain letters or numbers.".into()); }
    crate::ensure_department_storage(&app, &id)?;
    let now = timestamp();
    let sort_order: i64 = connection.query_row("SELECT COALESCE(MAX(sort_order), 0) + 1 FROM departments", [], |row| row.get(0)).map_err(|error| error.to_string())?;
    connection.execute("INSERT INTO departments (id, name, description, icon, active, sort_order, created_at, updated_at) VALUES (?, ?, ?, '✦', ?, ?, ?, ?)", params![id, name, department_description, if active { 1 } else { 0 }, sort_order, now, now]).map_err(|error| format!("Unable to create department: {error}"))?;
    audit(&connection, Some(&current.id), "department_created", "department", Some(&id), Some(&name))?;
    notify_best_effort(&connection, Some(&current.id), "department_created", "Department created", "A new church department was created.", Some("department"), Some(&id), "info");
    attach_logo(&app, department(&connection, &id)?)
}

#[tauri::command]
pub fn update_department(app: AppHandle, state: State<'_, SessionState>, token: String, department_id: String, name: String, department_description: String) -> Result<Department, String> {
    let mut connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    require(&current, "admin")?;
    let existing = department(&connection, department_id.trim())?;
    let name = required_name(&name)?;
    let department_description = description(&department_description)?;
    let transaction = connection.transaction().map_err(|error| error.to_string())?;
    transaction.execute("UPDATE departments SET name = ?, description = ?, updated_at = ? WHERE id = ?", params![name, department_description, timestamp(), existing.id]).map_err(|error| format!("Unable to update department: {error}"))?;
    audit(&transaction, Some(&current.id), "department_updated", "department", Some(&existing.id), Some(&format!("name={name}")))?;
    transaction.commit().map_err(|error| error.to_string())?;
    notify_best_effort(&connection, Some(&current.id), "department_updated", "Department updated", "A church department was updated.", Some("department"), Some(&existing.id), "info");
    attach_logo(&app, department(&connection, &existing.id)?)
}

#[tauri::command]
pub fn set_department_active(app: AppHandle, state: State<'_, SessionState>, token: String, department_id: String, active: bool) -> Result<Department, String> {
    let connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    require(&current, "admin")?;
    let existing = department(&connection, department_id.trim())?;
    if existing.id == "administration" && !active { return Err("The Administration department cannot be deactivated.".into()); }
    connection.execute("UPDATE departments SET active = ?, updated_at = ? WHERE id = ?", params![if active { 1 } else { 0 }, timestamp(), existing.id]).map_err(|error| format!("Unable to update department status: {error}"))?;
    let action = if active { "department_activated" } else { "department_deactivated" };
    audit(&connection, Some(&current.id), action, "department", Some(&existing.id), None)?;
    notify_best_effort(&connection, Some(&current.id), action, if active { "Department activated" } else { "Department deactivated" }, if active { "A church department is available for sign-in again." } else { "A church department was removed from new sign-in selection." }, Some("department"), Some(&existing.id), if active { "info" } else { "warning" });
    attach_logo(&app, department(&connection, &existing.id)?)
}

fn remove_existing_logos(app: &AppHandle, department_id: &str, keep: Option<&str>) -> Result<(), String> {
    let department = crate::ensure_department_storage(app, department_id)?;
    for extension in ["png", "jpg", "jpeg", "webp"] {
        if keep == Some(extension) { continue; }
        let path = department.join(format!("logo.{extension}"));
        if path.exists() {
            let metadata = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
            if metadata.file_type().is_symlink() || !metadata.is_file() { return Err("Existing department logo is not a regular file.".into()); }
            fs::remove_file(path).map_err(|error| format!("Unable to replace department logo: {error}"))?;
        }
    }
    Ok(())
}

#[tauri::command]
pub fn inspect_department_logo(app: AppHandle, state: State<'_, SessionState>, token: String, department_id: String, source_path: String) -> Result<String, String> {
    let connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    let _department = manageable_department(&connection, &current, &department_id)?;
    let (extension, bytes) = validate_logo(Path::new(&source_path))?;
    let mime = match extension.as_str() { "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", _ => "image/webp" };
    Ok(format!("data:{mime};base64,{}", BASE64.encode(bytes)))
}

#[tauri::command]
pub fn upload_department_logo(app: AppHandle, state: State<'_, SessionState>, token: String, department_id: String, source_path: String) -> Result<Department, String> {
    let connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    let managed = manageable_department(&connection, &current, &department_id)?;
    let (extension, bytes) = validate_logo(Path::new(&source_path))?;
    let destination = crate::department_logo_path(&app, &managed.id, &extension)?;
    let temporary = destination.with_extension(format!("{extension}.uploading"));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|error| format!("Unable to stage department logo: {error}"))?;
    if let Err(error) = file.write_all(&bytes).and_then(|_| file.sync_all()) { let _ = fs::remove_file(&temporary); return Err(format!("Unable to save department logo: {error}")); }
    fs::rename(&temporary, &destination).map_err(|error| { let _ = fs::remove_file(&temporary); format!("Unable to publish department logo: {error}") })?;
    remove_existing_logos(&app, &managed.id, Some(&extension))?;
    audit(&connection, Some(&current.id), "department_logo_updated", "department", Some(&managed.id), None)?;
    attach_logo(&app, department(&connection, &managed.id)?)
}

#[tauri::command]
pub fn remove_department_logo(app: AppHandle, state: State<'_, SessionState>, token: String, department_id: String) -> Result<Department, String> {
    let connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    let managed = manageable_department(&connection, &current, &department_id)?;
    remove_existing_logos(&app, &managed.id, None)?;
    audit(&connection, Some(&current.id), "department_logo_removed", "department", Some(&managed.id), None)?;
    attach_logo(&app, department(&connection, &managed.id)?)
}

#[tauri::command]
pub fn list_department_members(app: AppHandle, state: State<'_, SessionState>, token: String, department_id: String) -> Result<Vec<DepartmentMember>, String> {
    let connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    let department = manageable_department(&connection, &current, department_id.trim())?;
    let mut statement = connection.prepare("SELECT u.id, u.username, u.display_name, u.active, r.id, r.name, dm.role_id, dr.name FROM users u JOIN department_memberships dm ON dm.user_id = u.id JOIN user_roles ur ON ur.user_id = u.id JOIN roles r ON r.id = ur.role_id LEFT JOIN department_roles dr ON dr.id = dm.role_id WHERE dm.department_id = ? AND dm.active = 1 ORDER BY u.display_name COLLATE NOCASE, u.username").map_err(|error| error.to_string())?;
    let rows = statement.query_map(params![department.id], |row| Ok(DepartmentMember { id: row.get(0)?, username: row.get(1)?, display_name: row.get(2)?, active: row.get(3)?, global_role_id: row.get(4)?, global_role_name: row.get(5)?, department_role_id: row.get(6)?, department_role_name: row.get(7)?, member: true })).map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())
}

#[tauri::command]
pub fn list_department_users(app: AppHandle, state: State<'_, SessionState>, token: String, department_id: String) -> Result<Vec<DepartmentMember>, String> {
    let connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    let department = manageable_department(&connection, &current, department_id.trim())?;
    let mut statement = connection.prepare("SELECT u.id, u.username, u.display_name, u.active, r.id, r.name, dm.role_id, dr.name, CASE WHEN dm.user_id IS NULL OR dm.active = 0 THEN 0 ELSE 1 END FROM users u JOIN user_roles ur ON ur.user_id = u.id JOIN roles r ON r.id = ur.role_id LEFT JOIN department_memberships dm ON dm.user_id = u.id AND dm.department_id = ? LEFT JOIN department_roles dr ON dr.id = dm.role_id ORDER BY u.display_name COLLATE NOCASE, u.username").map_err(|error| error.to_string())?;
    let rows = statement.query_map(params![department.id], |row| Ok(DepartmentMember { id: row.get(0)?, username: row.get(1)?, display_name: row.get(2)?, active: row.get(3)?, global_role_id: row.get(4)?, global_role_name: row.get(5)?, department_role_id: row.get(6)?, department_role_name: row.get(7)?, member: row.get::<_, i64>(8)? == 1 })).map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())
}

#[tauri::command]
pub fn set_department_membership(app: AppHandle, state: State<'_, SessionState>, token: String, department_id: String, user_id: String, department_role: String, active: bool) -> Result<(), String> {
    let connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    require(&current, "membership")?;
    let department = manageable_department(&connection, &current, department_id.trim())?;
    if !matches!(department_role.as_str(), "department_manager" | "department_contributor" | "department_viewer") { return Err("Invalid department role.".into()); }
    if !valid_id(user_id.trim()) { return Err("Invalid user ID.".into()); }
    let user: Option<(String, String, String, i64)> = connection.query_row("SELECT u.id, u.username, r.id, u.active FROM users u JOIN user_roles ur ON ur.user_id = u.id JOIN roles r ON r.id = ur.role_id WHERE u.id = ?", params![user_id.trim()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))).optional().map_err(|error| error.to_string())?;
    let Some((user_id, username, role_id, user_active)) = user else { return Err("User not found.".into()); };
    if current.role != "admin" && (user_id == current.id || role_id == "admin") { let _ = audit(&connection, Some(&current.id), "permission_denied", "department_membership", Some(&format!("{}:{}", department.id, user_id)), Some("manager_cannot_modify_self_or_administrator")); return Err("Department Managers cannot modify their own membership or a global Administrator account.".into()); }
    if !active && department.id == "administration" && role_id == "admin" && user_active == 1 {
        let administrators: i64 = connection.query_row("SELECT COUNT(*) FROM users u JOIN user_roles ur ON ur.user_id = u.id JOIN department_memberships dm ON dm.user_id = u.id WHERE ur.role_id = 'admin' AND u.active = 1 AND dm.department_id = 'administration' AND dm.active = 1", [], |row| row.get(0)).map_err(|error| error.to_string())?;
        if administrators <= 1 { return Err("The Administration department must retain one active administrator membership.".into()); }
    }
    let previous_role: Option<String> = connection.query_row("SELECT role_id FROM department_memberships WHERE user_id = ? AND department_id = ?", params![user_id, department.id], |row| row.get(0)).optional().map_err(|error| error.to_string())?;
    let now = timestamp();
    connection.execute("INSERT INTO department_memberships (user_id, department_id, role_id, active, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT(user_id, department_id) DO UPDATE SET role_id = excluded.role_id, active = excluded.active, updated_at = excluded.updated_at", params![user_id, department.id, department_role, if active { 1 } else { 0 }, now, now]).map_err(|error| format!("Unable to update department membership: {error}"))?;
    let action = if !active { "department_membership_removed" } else if previous_role.is_some() { "department_role_changed" } else { "department_role_assigned" };
    audit(&connection, Some(&current.id), action, "department_membership", Some(&format!("{}:{}", department.id, user_id)), Some(&format!("user={username}; role={department_role}")))?;
    notify_best_effort(&connection, Some(&current.id), action, if !active { "Department member removed" } else { "Department role updated" }, if !active { "A user was removed from a church department." } else { "A user's church department role was updated." }, Some("department"), Some(&department.id), "info");
    Ok(())
}

/// Administrator-only reconciliation report for the Phase 15 ownership backfill.
/// This is intentionally read-only and does not assign or rewrite ownership.
#[tauri::command]
pub fn document_department_report(app: AppHandle, state: State<'_, SessionState>, token: String) -> Result<DocumentDepartmentReport, String> {
    let connection = database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    require(&current, "admin")?;
    let total_documents: i64 = connection.query_row("SELECT COUNT(*) FROM documents", [], |row| row.get(0)).map_err(|error| format!("Unable to count documents: {error}"))?;
    let mut mapped_statement = connection.prepare("SELECT d.id, d.name, COUNT(doc.id) FROM departments d LEFT JOIN documents doc ON doc.department_id = d.id GROUP BY d.id, d.name ORDER BY d.sort_order, d.name COLLATE NOCASE").map_err(|error| format!("Unable to load department ownership totals: {error}"))?;
    let mapped_by_department = mapped_statement.query_map([], |row| Ok(DocumentDepartmentCount { department_id: row.get(0)?, department_name: row.get(1)?, document_count: row.get(2)? })).map_err(|error| error.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
    let mapped_documents = mapped_by_department.iter().map(|item| item.document_count).sum();
    let mut unmapped_statement = connection.prepare("SELECT id, title, department FROM documents WHERE department_id IS NULL ORDER BY title COLLATE NOCASE, id").map_err(|error| format!("Unable to load unmapped documents: {error}"))?;
    let unmapped = unmapped_statement.query_map([], |row| Ok(UnmappedDocumentDepartment { id: row.get(0)?, title: row.get(1)?, original_department: row.get(2)? })).map_err(|error| error.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
    Ok(DocumentDepartmentReport { total_documents, mapped_documents, unmapped_documents: unmapped.len() as i64, mapped_by_department, unmapped })
}

#[cfg(test)]
mod ownership_tests {
    use super::{department_id_for_name, required_name};
    use rusqlite::Connection;

    #[test]
    fn accepts_amharic_english_and_numbers_but_rejects_blank_or_punctuation_names() {
        for value in ["ፋይናንስ", "የወጣቶች ክፍል", "Finance", "Finance 2026"] {
            assert_eq!(required_name(value).unwrap(), value);
        }
        for value in ["", "   ", "—…!?", "•••"] {
            assert!(required_name(value).is_err(), "expected invalid department name: {value:?}");
        }
    }

    #[test]
    fn amharic_names_get_safe_stable_ids_without_changing_existing_ascii_ids() {
        assert_eq!(department_id_for_name("Finance 2026"), "finance-2026");
        let first = department_id_for_name("ፋይናንስ");
        assert_eq!(first, department_id_for_name("ፋይናንስ"));
        assert!(first.starts_with("department-"));
        assert!(first.chars().all(|character| character.is_ascii_alphanumeric() || character == '-'));
    }

    #[test]
    fn phase_fifteen_migration_backfills_known_variants_without_rewriting_records() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch("CREATE TABLE departments (id TEXT PRIMARY KEY); INSERT INTO departments VALUES ('administration'), ('finance'), ('youth'), ('sunday-school'), ('choir'), ('media'), ('spiritual-service'); CREATE TABLE documents (id TEXT PRIMARY KEY, title TEXT, department TEXT, file_path TEXT, file_hash TEXT, status TEXT, document_date TEXT); INSERT INTO documents VALUES ('1', 'A', '  FINANCE ', '/storage/a', 'hash-a', 'active', '2026-01-01'), ('2', 'B', 'Sunday-School', '/storage/b', 'hash-b', 'active', '2026-01-01'), ('3', 'C', 'Spiritual  Service', '/storage/c', 'hash-c', 'active', '2026-01-01'), ('4', 'D', 'Unknown Ministry', '/storage/d', 'hash-d', 'active', '2026-01-01'), ('5', 'E', NULL, '/storage/e', 'hash-e', 'active', '2026-01-01'), ('6', 'F', '   ', '/storage/f', 'hash-f', 'active', '2026-01-01');").unwrap();
        connection.execute_batch(include_str!("../migrations/0013_add_document_department_ownership.sql")).unwrap();
        let rows = connection.prepare("SELECT id, department_id, title, department, file_path, file_hash FROM documents ORDER BY id").unwrap().query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, String>(2)?, row.get::<_, Option<String>>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?))).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(rows.iter().map(|row| row.1.clone()).collect::<Vec<_>>(), vec![Some("finance".into()), Some("sunday-school".into()), Some("spiritual-service".into()), None, None, None]);
        assert_eq!(rows[0].2, "A"); assert_eq!(rows[0].3.as_deref(), Some("  FINANCE ")); assert_eq!(rows[0].4, "/storage/a"); assert_eq!(rows[0].5, "hash-a");
    }
}
