use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row, SqlitePool,
};
use std::str::FromStr;

pub type DbPool = SqlitePool;

/// All metadata stored for a single uploaded document.
pub struct DocumentRecord {
    pub telegram_message_id: i64,
    pub telegram_chat_id: i64,
    pub telegram_thread_id: Option<i64>,
    pub sender_name: String,
    pub sender_user_id: i64,
    pub file_name: String,
    pub file_size: i64,
    pub mime_type: Option<String>,
    pub onedrive_path: String,
    pub onedrive_url: String,
    pub ocr_text: Option<String>,
    pub is_digital: bool,
}

/// One row returned from a search query.
pub struct SearchResult {
    pub file_name: String,
    pub sender_name: String,
    pub uploaded_at: String,
    pub onedrive_url: String,
}

/// Initialise the connection pool and run the inline schema migration.
///
/// `db_url` should be a SQLite URL such as `sqlite:data/bot.db`.
/// The parent directory must exist; create it before calling this.
pub async fn init_pool(db_url: &str) -> Result<DbPool> {
    let opts = SqliteConnectOptions::from_str(db_url)
        .with_context(|| format!("Invalid database URL: {db_url}"))?
        .create_if_missing(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await
        .with_context(|| format!("Could not open SQLite database at {db_url}"))?;

    // Enable WAL so reads never block writes and vice-versa.
    sqlx::query("PRAGMA journal_mode=WAL")
        .execute(&pool)
        .await?;

    // Main documents table
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS documents (
            id                  INTEGER PRIMARY KEY AUTOINCREMENT,
            telegram_message_id INTEGER NOT NULL,
            telegram_chat_id    INTEGER NOT NULL,
            telegram_thread_id  INTEGER,
            sender_name         TEXT    NOT NULL,
            sender_user_id      INTEGER NOT NULL,
            file_name           TEXT    NOT NULL,
            file_size           INTEGER NOT NULL,
            mime_type           TEXT,
            onedrive_path       TEXT    NOT NULL,
            onedrive_url        TEXT    NOT NULL,
            ocr_text            TEXT,
            is_digital          INTEGER NOT NULL DEFAULT 0,
            uploaded_at         TEXT    NOT NULL
        )",
    )
    .execute(&pool)
    .await?;

    // FTS5 virtual table — content= avoids duplicating text columns.
    sqlx::query(
        "CREATE VIRTUAL TABLE IF NOT EXISTS documents_fts USING fts5(
            file_name,
            ocr_text,
            sender_name,
            content='documents',
            content_rowid='id'
        )",
    )
    .execute(&pool)
    .await?;

    // Trigger to keep FTS index in sync on every INSERT.
    sqlx::query(
        "CREATE TRIGGER IF NOT EXISTS documents_ai
         AFTER INSERT ON documents BEGIN
             INSERT INTO documents_fts(rowid, file_name, ocr_text, sender_name)
             VALUES (new.id, new.file_name, new.ocr_text, new.sender_name);
         END",
    )
    .execute(&pool)
    .await?;

    tracing::info!(db_url = db_url, "Database initialised");
    Ok(pool)
}

/// Insert a document record and return the new row id.
pub async fn insert_document(pool: &DbPool, rec: &DocumentRecord) -> Result<i64> {
    let uploaded_at = Utc::now().to_rfc3339();
    let is_digital: i64 = if rec.is_digital { 1 } else { 0 };

    let row = sqlx::query(
        "INSERT INTO documents (
            telegram_message_id, telegram_chat_id, telegram_thread_id,
            sender_name, sender_user_id,
            file_name, file_size, mime_type,
            onedrive_path, onedrive_url,
            ocr_text, is_digital, uploaded_at
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
         RETURNING id",
    )
    .bind(rec.telegram_message_id)
    .bind(rec.telegram_chat_id)
    .bind(rec.telegram_thread_id)
    .bind(&rec.sender_name)
    .bind(rec.sender_user_id)
    .bind(&rec.file_name)
    .bind(rec.file_size)
    .bind(&rec.mime_type)
    .bind(&rec.onedrive_path)
    .bind(&rec.onedrive_url)
    .bind(&rec.ocr_text)
    .bind(is_digital)
    .bind(&uploaded_at)
    .fetch_one(pool)
    .await?;

    Ok(row.try_get("id")?)
}

/// Full-text search across file_name, ocr_text and sender_name.
/// Returns up to 5 results ordered by FTS5 rank (best match first).
///
/// The query string is wrapped in double quotes to prevent FTS5 from
/// interpreting operator characters (-, OR, AND, etc.) in user input.
pub async fn search_documents(pool: &DbPool, query: &str) -> Result<Vec<SearchResult>> {
    // Sanitise: escape any double-quotes inside the query, then wrap it.
    let safe_query = format!("\"{}\"", query.replace('"', "\"\""));

    let rows = sqlx::query(
        "SELECT d.file_name, d.sender_name, d.uploaded_at, d.onedrive_url
         FROM documents_fts
         JOIN documents d ON documents_fts.rowid = d.id
         WHERE documents_fts MATCH ?1
         ORDER BY rank
         LIMIT 5",
    )
    .bind(&safe_query)
    .fetch_all(pool)
    .await?;

    let results = rows
        .into_iter()
        .map(|row| SearchResult {
            file_name: row.try_get("file_name").unwrap_or_default(),
            sender_name: row.try_get("sender_name").unwrap_or_default(),
            uploaded_at: row.try_get("uploaded_at").unwrap_or_default(),
            onedrive_url: row.try_get("onedrive_url").unwrap_or_default(),
        })
        .collect();

    Ok(results)
}
