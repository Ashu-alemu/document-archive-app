use serde::Serialize;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_sql::{Migration, MigrationKind};

mod document_commands;
mod department_commands;
mod organization_commands;
mod backup_commands;
#[allow(dead_code)]
mod restore_journal;
mod security;
use security::{actor, require, SessionState};

const DATABASE_URL: &str = "sqlite:database/documents.db";
const MAX_FILE_SIZE: u64 = 100 * 1024 * 1024;
pub(crate) const MAX_DEPARTMENT_LOGO_SIZE: u64 = 5 * 1024 * 1024;

const STORAGE_CATEGORIES: &[&str] = &[
    "letters",
    "receipts",
    "bills",
    "meetings",
    "reports",
    "certificates",
    "contracts",
    "payments",
    "photos",
    "other",
];

pub(crate) fn registered_migrations() -> Vec<Migration> {
    vec![
        Migration { version: 1, description: "create_documents", sql: include_str!("../migrations/0001_create_documents.sql"), kind: MigrationKind::Up },
        Migration { version: 2, description: "add_ocr_text", sql: include_str!("../migrations/0002_add_ocr_text.sql"), kind: MigrationKind::Up },
        Migration { version: 3, description: "add_ocr_status", sql: include_str!("../migrations/0003_add_ocr_status.sql"), kind: MigrationKind::Up },
        Migration { version: 4, description: "add_authentication", sql: include_str!("../migrations/0004_add_authentication.sql"), kind: MigrationKind::Up },
        Migration { version: 5, description: "add_audit_logs", sql: include_str!("../migrations/0005_add_audit_logs.sql"), kind: MigrationKind::Up },
        Migration { version: 6, description: "harden_audit_indexes", sql: include_str!("../migrations/0006_harden_audit_indexes.sql"), kind: MigrationKind::Up },
        Migration { version: 7, description: "add_backup_history", sql: include_str!("../migrations/0007_add_backup_history.sql"), kind: MigrationKind::Up },
        Migration { version: 8, description: "advanced_archive", sql: include_str!("../migrations/0008_advanced_archive.sql"), kind: MigrationKind::Up },
        Migration { version: 9, description: "add_notifications", sql: include_str!("../migrations/0009_add_notifications.sql"), kind: MigrationKind::Up },
        Migration { version: 10, description: "add_security_preferences", sql: include_str!("../migrations/0010_add_security_preferences.sql"), kind: MigrationKind::Up },
        Migration { version: 11, description: "add_departments", sql: include_str!("../migrations/0011_add_departments.sql"), kind: MigrationKind::Up },
        Migration { version: 12, description: "add_department_roles", sql: include_str!("../migrations/0012_add_department_roles.sql"), kind: MigrationKind::Up },
        Migration { version: 13, description: "add_document_department_ownership", sql: include_str!("../migrations/0013_add_document_department_ownership.sql"), kind: MigrationKind::Up },
    ]
}

pub(crate) fn current_migration_version() -> i64 {
    registered_migrations().iter().map(|migration| migration.version).max().unwrap_or(0)
}

#[derive(Serialize)]
pub struct FileInspection {
    file_name: String,
    mime_type: String,
    file_size: u64,
    file_hash: String,
}

#[derive(Serialize)]
pub struct StoredFile {
    stored_file_name: String,
    file_path: String,
    file_size: u64,
    file_hash: String,
    mime_type: String,
    ocr_text: Option<String>,
    ocr_status: String,
    ocr_message: Option<String>,
}

#[derive(Serialize)]
pub struct ExtractedText {
    text: Option<String>,
    status: String,
    available: bool,
    message: Option<String>,
}

const OCR_LANGUAGE: &str = "amh+eng";

#[derive(Debug, Clone, PartialEq, Eq)]
struct OcrToolPaths {
    tesseract: PathBuf,
    pdftotext: PathBuf,
    pdftoppm: PathBuf,
    tessdata: PathBuf,
}

impl OcrToolPaths {
    fn from_resource_dir(resource_dir: &Path) -> Self {
        let root = resource_dir.join("ocr").join("windows");
        let executable = |name: &str| {
            if cfg!(target_os = "windows") { root.join(format!("{name}.exe")) } else { root.join(name) }
        };
        Self {
            tesseract: executable("tesseract"),
            pdftotext: executable("pdftotext"),
            pdftoppm: executable("pdftoppm"),
            tessdata: root.join("tessdata"),
        }
    }
}

fn ocr_tool_paths(app: &AppHandle) -> Result<OcrToolPaths, String> {
    let resource_dir = app.path().resource_dir().map_err(|error| format!("Unable to locate the application resources: {error}"))?;
    Ok(OcrToolPaths::from_resource_dir(&resource_dir))
}

fn require_regular_file(path: &Path, description: &str) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path).map_err(|_| format!("{description} is missing from the application package. Expected: {}", path.display()))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() { return Err(format!("{description} is not a regular file. Expected: {}", path.display())); }
    Ok(())
}

fn validate_tesseract(paths: &OcrToolPaths) -> Result<(), String> {
    require_regular_file(&paths.tesseract, "The application-local Tesseract executable")?;
    require_regular_file(&paths.tessdata.join("amh.traineddata"), "Amharic Tesseract language data (amh.traineddata)")?;
    require_regular_file(&paths.tessdata.join("eng.traineddata"), "English Tesseract language data (eng.traineddata)")?;
    Ok(())
}

fn validate_poppler(paths: &OcrToolPaths) -> Result<(), String> {
    require_regular_file(&paths.pdftotext, "The application-local Poppler pdftotext executable")?;
    require_regular_file(&paths.pdftoppm, "The application-local Poppler pdftoppm executable")?;
    Ok(())
}

fn allowed_extension(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "pdf" => Some("application/pdf"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "webp" => Some("image/webp"),
        "doc" => Some("application/msword"),
        "docx" => Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        "txt" => Some("text/plain"),
        _ => None,
    }
}

fn category_for(document_type: &str) -> &'static str {
    match document_type.to_ascii_lowercase().as_str() {
        value if value.contains("letter") => "letters",
        value if value.contains("receipt") => "receipts",
        value if value.contains("bill") || value.contains("invoice") => "bills",
        value if value.contains("meeting") => "meetings",
        value if value.contains("report") => "reports",
        value if value.contains("certificate") => "certificates",
        value if value.contains("contract") || value.contains("agreement") => "contracts",
        value if value.contains("payment") => "payments",
        value if value.contains("photo") || value.contains("scan") => "photos",
        _ => "other",
    }
}

fn hash_file(path: &Path) -> Result<(u64, String), String> {
    let mut file = fs::File::open(path).map_err(|error| format!("Unable to read file: {error}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 1024 * 1024];
    let mut size = 0_u64;
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|error| format!("Unable to read file: {error}"))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
        size += count as u64;
        if size > MAX_FILE_SIZE {
            return Err("File exceeds the 100 MB size limit.".into());
        }
    }
    Ok((size, hex::encode(hasher.finalize())))
}

fn command_text(command: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new(command)
        .args(args)
        .output()
        .map_err(|error| format!("Unable to run {}: {error}", command.display()))?;
    if !output.status.success() {
        let details = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if details.is_empty() {
            format!("{} exited with status {}.", command.display(), output.status)
        } else {
            format!("{} failed: {details}", command.display())
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn text_pdf(paths: &OcrToolPaths, path: &Path) -> Result<String, String> {
    require_regular_file(&paths.pdftotext, "The application-local Poppler pdftotext executable")?;
    command_text(
        &paths.pdftotext,
        &["-enc", "UTF-8", &path.to_string_lossy(), "-"],
    )
}

fn ocr_image(paths: &OcrToolPaths, path: &Path) -> Result<String, String> {
    validate_tesseract(paths)?;
    command_text(&paths.tesseract, &[&path.to_string_lossy(), "stdout", "-l", OCR_LANGUAGE, "--tessdata-dir", &paths.tessdata.to_string_lossy()])
}

fn ocr_pdf(paths: &OcrToolPaths, path: &Path) -> Result<String, String> {
    validate_poppler(paths)?;
    validate_tesseract(paths)?;
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("Unable to create OCR workspace: {error}"))?
        .as_nanos();
    let directory = std::env::temp_dir().join(format!("document-archive-ocr-{suffix}"));
    fs::create_dir_all(&directory)
        .map_err(|error| format!("Unable to create OCR workspace: {error}"))?;
    let prefix = directory.join("page");
    let result = (|| {
        command_text(
            &paths.pdftoppm,
            &[
                "-png",
                "-r",
                "200",
                &path.to_string_lossy(),
                &prefix.to_string_lossy(),
            ],
        )?;
        let mut pages = fs::read_dir(&directory)
            .map_err(|error| format!("Unable to read OCR workspace: {error}"))?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|page| page.extension().is_some_and(|extension| extension == "png"))
            .collect::<Vec<_>>();
        pages.sort();
        let mut text = String::new();
        for page in pages {
            let page_text = ocr_image(paths, &page)?;
            if !page_text.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&page_text);
            }
        }
        Ok(text)
    })();
    let _ = fs::remove_dir_all(&directory);
    result
}

fn extract_text(app: &AppHandle, path: &Path) -> Result<ExtractedText, String> {
    let paths = ocr_tool_paths(app)?;
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if extension == "pdf" {
        match text_pdf(&paths, path) {
            Ok(text) if !text.is_empty() => {
                return Ok(ExtractedText {
                    text: Some(text),
                    status: "completed".into(),
                    available: true,
                    message: None,
                });
            }
            Ok(_) => {}
            Err(error) if !error.contains("pdftotext executable is missing") => return Err(error),
            Err(_) => {}
        }
        return match ocr_pdf(&paths, path) {
            Ok(text) if !text.is_empty() => Ok(ExtractedText {
                text: Some(text),
                status: "completed".into(),
                available: true,
                message: None,
            }),
            Ok(_) => Ok(ExtractedText {
                text: None,
                status: "completed".into(),
                available: true,
                message: Some("No text was detected.".into()),
            }),
            Err(error) => Ok(ExtractedText { text: None, status: "failed".into(), available: false, message: Some(format!("Scanned PDF OCR could not run: {error}")) }),
        };
    }
    if !matches!(extension.as_str(), "jpg" | "jpeg" | "png" | "webp") {
        return Ok(ExtractedText {
            text: None,
            status: "skipped".into(),
            available: true,
            message: None,
        });
    }
    match ocr_image(&paths, path) {
        Ok(text) if !text.is_empty() => Ok(ExtractedText {
            text: Some(text),
            status: "completed".into(),
            available: true,
            message: None,
        }),
        Ok(_) => Ok(ExtractedText {
            text: None,
            status: "completed".into(),
            available: true,
            message: Some("No text was detected.".into()),
        }),
        Err(error) => Ok(ExtractedText { text: None, status: "failed".into(), available: false, message: Some(format!("Image OCR could not run: {error}")) }),
    }
}

pub(crate) fn storage_root(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map(|path| path.join("storage"))
        .map_err(|error| error.to_string())
}

fn safe_storage_component(value: &str, label: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 80 || !value.chars().all(|character| character.is_ascii_alphanumeric() || character == '-') {
        return Err(format!("Invalid {label}."));
    }
    Ok(())
}

pub(crate) fn department_storage_relative_path(department_id: &str, document_type: &str, year: &str, month: &str) -> Result<PathBuf, String> {
    safe_storage_component(department_id, "department identifier")?;
    if year.len() != 4 || !year.chars().all(|character| character.is_ascii_digit()) { return Err("Invalid document year.".into()); }
    if month.len() != 2 || !month.chars().all(|character| character.is_ascii_digit()) { return Err("Invalid document month.".into()); }
    Ok(PathBuf::from(department_id).join(category_for(document_type)).join(year).join(month))
}

fn reject_symlink_components(root: &Path, path: &Path) -> Result<(), String> {
    let relative = path.strip_prefix(root).map_err(|_| "Managed path is outside the storage root.".to_string())?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else { return Err("Managed path contains an invalid component.".into()); };
        current.push(name);
        if fs::symlink_metadata(&current).map_err(|_| "Managed path is unavailable.".to_string())?.file_type().is_symlink() {
            return Err("Symbolic links are not allowed in managed storage.".into());
        }
    }
    Ok(())
}

pub(crate) fn ensure_department_storage(app: &AppHandle, department_id: &str) -> Result<PathBuf, String> {
    safe_storage_component(department_id, "department identifier")?;
    let root = storage_root(app)?;
    fs::create_dir_all(&root).map_err(|error| format!("Unable to create managed storage: {error}"))?;
    let canonical_root = root.canonicalize().map_err(|_| "Managed storage is unavailable.".to_string())?;
    let department = root.join(department_id);
    if department.exists() && fs::symlink_metadata(&department).map_err(|_| "Unable to inspect department storage.".to_string())?.file_type().is_symlink() {
        return Err("Department storage cannot be a symbolic link.".into());
    }
    fs::create_dir_all(&department).map_err(|error| format!("Unable to create department storage: {error}"))?;
    reject_symlink_components(&canonical_root, &department)?;
    let canonical_department = department.canonicalize().map_err(|_| "Department storage is unavailable.".to_string())?;
    if !canonical_department.starts_with(&canonical_root) { return Err("Department storage is outside the managed storage root.".into()); }
    Ok(canonical_department)
}

pub(crate) fn department_logo_path(app: &AppHandle, department_id: &str, extension: &str) -> Result<PathBuf, String> {
    let department = ensure_department_storage(app, department_id)?;
    let extension = extension.to_ascii_lowercase();
    if !matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "webp") { return Err("Unsupported department logo format.".into()); }
    let path = department.join(format!("logo.{extension}"));
    if path.exists() && reject_symlink_components(&department, &path).is_err() { return Err("Department logo path is unsafe.".into()); }
    Ok(path)
}

pub(crate) fn department_logo_data_url(app: &AppHandle, department_id: &str) -> Result<Option<String>, String> {
    let department = ensure_department_storage(app, department_id)?;
    for extension in ["png", "jpg", "jpeg", "webp"] {
        let path = department.join(format!("logo.{extension}"));
        if !path.exists() { continue; }
        let metadata = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() || !metadata.is_file() { return Err("Department logo is not a regular file.".into()); }
        if metadata.len() > MAX_DEPARTMENT_LOGO_SIZE { return Err("Department logo exceeds the 5 MB size limit.".into()); }
        let bytes = fs::read(&path).map_err(|error| error.to_string())?;
        let mime = match extension { "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", _ => "image/webp" };
        return Ok(Some(format!("data:{mime};base64,{}", BASE64.encode(bytes))));
    }
    Ok(None)
}

pub(crate) fn department_storage_directory(app: &AppHandle, department_id: &str, document_type: &str, year: &str, month: &str) -> Result<PathBuf, String> {
    let department = ensure_department_storage(app, department_id)?;
    let relative = department_storage_relative_path(department_id, document_type, year, month)?;
    let directory = department.join(relative.strip_prefix(department_id).map_err(|_| "Invalid department storage path.".to_string())?);
    fs::create_dir_all(&directory).map_err(|error| format!("Unable to create storage directory: {error}"))?;
    reject_symlink_components(&department, &directory)?;
    let canonical = directory.canonicalize().map_err(|_| "Managed storage is unavailable.".to_string())?;
    if !canonical.starts_with(&department) { return Err("Managed storage path is outside the department directory.".into()); }
    Ok(canonical)
}

pub(crate) fn managed_file_path(app: &AppHandle, value: &str) -> Result<PathBuf, String> {
    let root = storage_root(app)?.canonicalize().map_err(|_| "Managed storage is unavailable.".to_string())?;
    let raw = PathBuf::from(value);
    reject_symlink_components(&root, &raw)?;
    let path = raw.canonicalize().map_err(|_| "The managed file does not exist.".to_string())?;
    if !path.starts_with(&root) || !path.is_file() { return Err("The requested file is outside managed storage.".into()); }
    Ok(path)
}

fn ensure_directories(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let app_data = app.path().app_config_dir()?;
    fs::create_dir_all(app_data.join("database"))?;
    fs::create_dir_all(app_data.join("thumbnails"))?;
    fs::create_dir_all(app_data.join("backups"))?;
    fs::create_dir_all(app_data.join("logs"))?;
    for category in STORAGE_CATEGORIES {
        fs::create_dir_all(app_data.join("storage").join(category))?;
    }
    Ok(())
}

#[tauri::command]
fn inspect_file(source_path: String) -> Result<FileInspection, String> {
    let path = PathBuf::from(&source_path);
    let mime_type = allowed_extension(&path).ok_or_else(|| {
        "Unsupported file type. Allowed: PDF, JPG, JPEG, PNG, WEBP, DOC, DOCX, TXT.".to_string()
    })?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Invalid file name.")?
        .to_string();
    let (file_size, file_hash) = hash_file(&path)?;
    Ok(FileInspection {
        file_name,
        mime_type: mime_type.into(),
        file_size,
        file_hash,
    })
}

#[tauri::command]
fn store_file(
    app: AppHandle,
    state: State<'_, SessionState>,
    token: String,
    source_path: String,
    document_id: String,
    document_type: String,
    year: String,
    month: String,
) -> Result<StoredFile, String> {
    let connection = security::database_connection(&app)?;
    let current = actor(&connection, &state, &token)?;
    require(&current, "create")?;
    let source = PathBuf::from(&source_path);
    let mime_type =
        allowed_extension(&source).ok_or_else(|| "Unsupported file type.".to_string())?;
    let original_extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .ok_or("File has no extension.")?
        .to_ascii_lowercase();
    let (file_size, file_hash) = hash_file(&source)?;
    let directory = department_storage_directory(&app, &current.department_id, &document_type, &year, &month)?;
    let stored_file_name = format!("{document_id}.{original_extension}");
    let destination = directory.join(&stored_file_name);
    if destination.exists() || fs::symlink_metadata(&destination).is_ok() {
        return Err("A managed file with this identifier already exists.".into());
    }
    let temporary = destination.with_extension(format!("{original_extension}.part"));
    let mut output = fs::OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|error| format!("Unable to prepare managed file: {error}"))?;
    let mut input = fs::File::open(&source).map_err(|error| format!("Unable to read file: {error}"))?;
    if let Err(error) = std::io::copy(&mut input, &mut output) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Unable to copy file: {error}"));
    }
    output.sync_all().map_err(|error| { let _ = fs::remove_file(&temporary); format!("Unable to finalize copied file: {error}") })?;
    if let Err(error) = fs::rename(&temporary, &destination) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Unable to finalize copied file: {error}"));
    }
    let extracted = extract_text(&app, &destination).unwrap_or(ExtractedText { text: None, status: "failed".into(), available: false, message: Some("Text extraction failed after the file was stored.".into()) });
    Ok(StoredFile {
        stored_file_name,
        file_path: destination.to_string_lossy().into_owned(),
        file_size,
        file_hash,
        mime_type: mime_type.into(),
        ocr_text: extracted.text,
        ocr_status: extracted.status,
        ocr_message: extracted.message,
    })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let migrations = registered_migrations();
    tauri::Builder::default()
        .manage(SessionState::default())
        .setup(|app| {
            ensure_directories(app.handle()).map_err(|error| {
                Box::new(std::io::Error::other(error.to_string())) as Box<dyn std::error::Error>
            })?;
            if cfg!(debug_assertions) {
                app.handle().plugin(
                    tauri_plugin_log::Builder::default()
                        .level(log::LevelFilter::Info)
                        .build(),
                )?;
            }
            #[cfg(target_os = "linux")]
            start_suspend_monitor(app.handle().clone());
            Ok(())
        })
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_sql::Builder::default()
                .add_migrations(DATABASE_URL, migrations)
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            security::auth_status,
            security::list_departments,
            security::select_department,
            department_commands::list_all_departments,
            department_commands::list_manageable_departments,
            department_commands::create_department,
            department_commands::update_department,
            department_commands::set_department_active,
            department_commands::inspect_department_logo,
            department_commands::upload_department_logo,
            department_commands::remove_department_logo,
            department_commands::list_department_members,
            department_commands::list_department_users,
            department_commands::set_department_membership,
            department_commands::document_department_report,
            security::setup_admin,
            security::login,
            security::logout,
            security::lock_session,
            security::reauthenticate,
            security::get_security_preferences,
            security::save_security_preferences,
            security::list_users,
            security::create_user,
            security::update_user,
            security::change_user_role,
            security::delete_user,
            security::change_password,
            security::get_audit_logs,
            security::list_notifications,
            security::count_unread_notifications,
            security::mark_notification_read,
            security::mark_all_notifications_read,
            backup_commands::create_backup,
            backup_commands::list_backups,
            backup_commands::verify_backup,
            backup_commands::restore_backup,
            document_commands::find_documents,
            document_commands::find_recent_documents,
            document_commands::find_document_by_id,
            document_commands::find_document_by_hash,
            document_commands::insert_document,
            document_commands::update_document,
            document_commands::delete_document,
            document_commands::open_document,
            document_commands::set_document_favorite,
            organization_commands::list_categories,
            organization_commands::create_category,
            organization_commands::rename_category,
            organization_commands::delete_category,
            organization_commands::list_tags,
            organization_commands::create_tag,
            organization_commands::rename_tag,
            organization_commands::delete_tag,
            inspect_file,
            store_file,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(target_os = "linux")]
fn start_suspend_monitor(app: AppHandle) {
    std::thread::spawn(move || {
        let Ok(mut monitor) = Command::new("dbus-monitor")
            .args(["--system", "type='signal',sender='org.freedesktop.login1',interface='org.freedesktop.login1.Manager',member='PrepareForSleep'"])
            .stdout(std::process::Stdio::piped())
            .spawn() else { log::warn!("Suspend monitoring unavailable: dbus-monitor is not installed."); return; };
        let Some(stdout) = monitor.stdout.take() else { return; };
        let mut reader = std::io::BufReader::new(stdout);
        let mut line = String::new();
        let mut pending_signal = false;
        loop {
            line.clear();
            if std::io::BufRead::read_line(&mut reader, &mut line).unwrap_or(0) == 0 { break; }
            if line.contains("member=\"PrepareForSleep\"") { pending_signal = true; continue; }
            if pending_signal && line.contains("boolean true") { let _ = app.emit("system-suspend", ()); pending_signal = false; }
            else if pending_signal && line.contains("boolean false") { let _ = app.emit("system-resume", ()); pending_signal = false; }
        }
    });
}

#[cfg(test)]
mod storage_tests {
    use super::department_storage_relative_path;

    #[test]
    fn department_storage_preserves_category_year_month_layout() {
        assert_eq!(
            department_storage_relative_path("finance", "Invoice", "2026", "03").unwrap().to_string_lossy(),
            "finance/bills/2026/03"
        );
        assert_eq!(
            department_storage_relative_path("sunday-school", "Meeting notes", "2026", "11").unwrap().to_string_lossy(),
            "sunday-school/meetings/2026/11"
        );
    }

    #[test]
    fn department_storage_rejects_unsafe_components() {
        assert!(department_storage_relative_path("../finance", "Other", "2026", "03").is_err());
        assert!(department_storage_relative_path("finance/other", "Other", "2026", "03").is_err());
        assert!(department_storage_relative_path("finance", "Other", "2026", "../03").is_err());
        assert!(department_storage_relative_path("finance", "Other", "26", "03").is_err());
    }
}

#[cfg(test)]
mod ocr_tests {
    use super::{validate_poppler, validate_tesseract, OcrToolPaths, OCR_LANGUAGE};
    use std::{fs, path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

    fn test_directory() -> PathBuf {
        std::env::temp_dir().join(format!("document-archive-ocr-test-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()))
    }

    #[test]
    fn resolves_all_ocr_tools_under_the_application_resource_directory() {
        let root = PathBuf::from("C:/Program Files/Document Archive/resources");
        let paths = OcrToolPaths::from_resource_dir(&root);
        assert_eq!(paths.tessdata, root.join("ocr/windows/tessdata"));
        assert!(paths.tesseract.starts_with(root.join("ocr/windows")));
        assert!(paths.pdftotext.starts_with(root.join("ocr/windows")));
        assert!(paths.pdftoppm.starts_with(root.join("ocr/windows")));
        assert_eq!(OCR_LANGUAGE, "amh+eng");
    }

    #[test]
    fn reports_missing_application_local_ocr_files() {
        let root = test_directory();
        let paths = OcrToolPaths::from_resource_dir(&root);
        let tesseract_error = validate_tesseract(&paths).unwrap_err();
        assert!(tesseract_error.contains("Tesseract executable"));
        assert!(tesseract_error.contains("Expected:"));
        let poppler_error = validate_poppler(&paths).unwrap_err();
        assert!(poppler_error.contains("pdftotext executable"));
        assert!(poppler_error.contains("Expected:"));
    }

    #[test]
    fn validates_both_languages_and_poppler_tools_when_present() {
        let root = test_directory();
        let paths = OcrToolPaths::from_resource_dir(&root);
        fs::create_dir_all(&paths.tessdata).unwrap();
        for path in [&paths.tesseract, &paths.pdftotext, &paths.pdftoppm, &paths.tessdata.join("amh.traineddata"), &paths.tessdata.join("eng.traineddata")] {
            fs::write(path, b"test").unwrap();
        }
        assert!(validate_tesseract(&paths).is_ok());
        assert!(validate_poppler(&paths).is_ok());
        fs::remove_dir_all(root).unwrap();
    }
}
