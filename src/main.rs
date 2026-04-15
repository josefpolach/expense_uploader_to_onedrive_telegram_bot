mod db;
mod ocr;
mod onedrive;
mod whitelist;

use anyhow::Result;
use chrono::{Datelike, Local};
use db::{DbPool, DocumentRecord};
use onedrive::OneDriveClient;
use teloxide::{
    net::Download,
    prelude::*,
    types::{BotCommand, Document, Message, MessageId, ParseMode, PhotoSize, ReactionType, ReplyParameters},
    update_listeners::polling_default,
};
use tracing::{debug, error, info, warn};
use whitelist::Whitelist;

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("expense_document_uploader=debug".parse()?),
        )
        .init();

    info!("Starting expense document uploader bot");

    #[cfg(feature = "ocr")]
    info!("OCR feature: ENABLED (eng+ces+slk+deu)");
    #[cfg(not(feature = "ocr"))]
    info!("OCR feature: DISABLED (build with --features ocr to enable)");

    let bot = Bot::from_env();

    // Clear any previously set webhook so long polling works.
    match bot.delete_webhook().await {
        Ok(_) => info!("Webhook cleared (or was not set)"),
        Err(e) => warn!(error = %e, "Could not delete webhook"),
    }

    // Register bot commands so they appear in the "/" menu in Telegram.
    match bot
        .set_my_commands(vec![BotCommand::new(
            "search",
            "Search uploaded documents: /search <keywords>",
        )])
        .await
    {
        Ok(_) => info!("Bot commands registered"),
        Err(e) => warn!(error = %e, "Could not register bot commands"),
    }

    let whitelist = Whitelist::from_env();

    // Initialise SQLite database.
    let db_url = std::env::var("DB_PATH")
        .map(|p| format!("sqlite:{p}"))
        .unwrap_or_else(|_| "sqlite:data/bot.db".to_string());

    // Ensure the data directory exists.
    if let Some(path) = db_url.strip_prefix("sqlite:") {
        if let Some(parent) = std::path::Path::new(path).parent() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let pool = db::init_pool(&db_url).await?;

    let handler = Update::filter_message()
        .branch(
            dptree::filter(|msg: Message| msg.document().is_some())
                .endpoint(handle_document),
        )
        .branch(
            dptree::filter(|msg: Message| msg.photo().is_some())
                .endpoint(handle_photo),
        )
        .branch(
            dptree::filter(|msg: Message| {
                msg.text()
                    .map(|t| t.starts_with("/search"))
                    .unwrap_or(false)
            })
            .endpoint(handle_search),
        )
        .endpoint(handle_plain_message);

    let listener = polling_default(bot.clone()).await;

    Dispatcher::builder(bot, handler)
        .dependencies(dptree::deps![whitelist, pool])
        .enable_ctrlc_handler()
        .build()
        .dispatch_with_listener(
            listener,
            LoggingErrorHandler::with_custom_text("dispatcher error"),
        )
        .await;

    Ok(())
}

// ── Helpers ──────────────────────────────────────────────────────────────────

fn check_whitelist(msg: &Message, whitelist: &Whitelist) -> bool {
    let user_id = msg.from.as_ref().map(|u| u.id.0 as i64);
    let thread_id = msg.thread_id.map(|t| t.0 .0);
    whitelist.is_allowed(user_id, msg.chat.id.0, thread_id)
}

fn sender_name(msg: &Message) -> String {
    msg.from
        .as_ref()
        .map(|u| u.full_name())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Puts a 👀 reaction on the message to acknowledge receipt.
async fn react_eyes(bot: &Bot, chat_id: ChatId, message_id: MessageId) {
    let result = bot
        .set_message_reaction(chat_id, message_id)
        .reaction(vec![ReactionType::Emoji {
            emoji: "👀".to_string(),
        }])
        .await;

    if let Err(e) = result {
        debug!(error = %e, "Could not set 👀 reaction (non-fatal)");
    }
}

/// Escapes `&`, `<`, `>`, `"` for Telegram HTML parse mode.
fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Format an ISO 8601 timestamp into a short human-readable date.
/// Prepend a `YYYY-MM-DD_HH-MM-SS_` timestamp to a filename.
/// Colons are replaced with dashes so the name is safe on all filesystems.
fn with_timestamp(name: &str) -> String {
    let ts = Local::now().format("%Y-%m-%d_%H-%M-%S");
    format!("{ts}_{name}")
}

fn fmt_date(iso: &str) -> String {
    // "2026-04-15T20:01:52.005520Z" → "2026-04-15"
    iso.get(..10).unwrap_or(iso).to_string()
}

// ── Handlers ─────────────────────────────────────────────────────────────────

async fn handle_plain_message(msg: Message, whitelist: Whitelist) -> ResponseResult<()> {
    if !check_whitelist(&msg, &whitelist) {
        return Ok(());
    }

    debug!(
        chat_id = %msg.chat.id,
        from = %sender_name(&msg),
        text = %msg.text().unwrap_or("<non-text>"),
        "Plain message received (no attachment, skipping upload)"
    );

    Ok(())
}

async fn handle_document(
    bot: Bot,
    msg: Message,
    whitelist: Whitelist,
    pool: DbPool,
) -> ResponseResult<()> {
    if !check_whitelist(&msg, &whitelist) {
        return Ok(());
    }

    let document: &Document = match msg.document() {
        Some(d) => d,
        None => return Ok(()),
    };

    let file_name = with_timestamp(
        &document
            .file_name
            .clone()
            .unwrap_or_else(|| format!("{}.bin", document.file.id)),
    );
    let mime_type = document.mime_type.as_ref().map(|m| m.essence_str().to_string());
    let file_size = document.file.size as i64;
    let from = sender_name(&msg);
    let user_id = msg.from.as_ref().map(|u| u.id.0 as i64).unwrap_or(0);

    info!(
        chat_id = %msg.chat.id,
        from = %from,
        file_name = %file_name,
        size_bytes = file_size,
        "Document received, starting upload"
    );

    react_eyes(&bot, msg.chat.id, msg.id).await;

    // Download
    let data = match download_file(&bot, &document.file.id).await {
        Ok(d) => d,
        Err(e) => {
            error!(file_name = %file_name, error = %e, "Download failed");
            send_error(&bot, &msg, &file_name, &e.to_string()).await?;
            return Ok(());
        }
    };

    // OCR
    let ocr = ocr::extract_text(data.clone(), mime_type.as_deref(), &file_name).await;

    // Upload to OneDrive
    let now = Local::now();
    let folder_path = format!("{}/{:02}", now.year(), now.month());

    let upload_result = {
        use bytes::Bytes;
        let client = match OneDriveClient::from_env() {
            Ok(c) => c,
            Err(e) => {
                error!(error = %e, "OneDrive client init failed");
                send_error(&bot, &msg, &file_name, &e.to_string()).await?;
                return Ok(());
            }
        };
        client.upload(Bytes::from(data), &folder_path, &file_name).await
    };

    match upload_result {
        Ok(url) => {
            info!(file_name = %file_name, url = %url, "Document uploaded successfully");

            // Persist metadata
            let rec = DocumentRecord {
                telegram_message_id: msg.id.0 as i64,
                telegram_chat_id: msg.chat.id.0,
                telegram_thread_id: msg.thread_id.map(|t| t.0 .0 as i64),
                sender_name: from,
                sender_user_id: user_id,
                file_name: file_name.clone(),
                file_size,
                mime_type,
                onedrive_path: folder_path.clone(),
                onedrive_url: url.clone(),
                ocr_text: if ocr.text.is_empty() { None } else { Some(ocr.text) },
                is_digital: ocr.is_digital,
            };
            if let Err(e) = db::insert_document(&pool, &rec).await {
                error!(error = %e, "Failed to save document metadata to DB");
            }

            let ocr_line = if cfg!(feature = "ocr") {
                if ocr.is_digital {
                    "\n🔍 Text extracted (digital PDF)"
                } else {
                    "\n🔍 Text extracted via OCR"
                }
            } else {
                ""
            };

            bot.send_message(
                msg.chat.id,
                format!(
                    "✅ Done! 📄 <b>{}</b> saved to OneDrive.\n📁 Location: <code>{}</code>\n🔗 <a href=\"{}\">Open file</a>{}",
                    escape_html(&file_name),
                    escape_html(&folder_path),
                    escape_html(&url),
                    ocr_line,
                ),
            )
            .parse_mode(ParseMode::Html)
            .reply_parameters(ReplyParameters::new(msg.id))
            .await?;
        }
        Err(e) => {
            error!(file_name = %file_name, error = %e, "Upload failed");
            send_error(&bot, &msg, &file_name, &e.to_string()).await?;
        }
    }

    Ok(())
}

async fn handle_photo(
    bot: Bot,
    msg: Message,
    whitelist: Whitelist,
    pool: DbPool,
) -> ResponseResult<()> {
    if !check_whitelist(&msg, &whitelist) {
        return Ok(());
    }

    let photos: &[PhotoSize] = match msg.photo() {
        Some(p) => p,
        None => return Ok(()),
    };

    let photo = match photos.iter().max_by_key(|p| p.width * p.height) {
        Some(p) => p,
        None => return Ok(()),
    };

    let file_name = with_timestamp(&format!("photo_{}.jpg", photo.file.id));
    let from = sender_name(&msg);
    let user_id = msg.from.as_ref().map(|u| u.id.0 as i64).unwrap_or(0);

    info!(
        chat_id = %msg.chat.id,
        from = %from,
        file_name = %file_name,
        width = photo.width,
        height = photo.height,
        "Photo received, starting upload"
    );

    react_eyes(&bot, msg.chat.id, msg.id).await;

    let data = match download_file(&bot, &photo.file.id).await {
        Ok(d) => d,
        Err(e) => {
            error!(file_name = %file_name, error = %e, "Download failed");
            send_error(&bot, &msg, &file_name, &e.to_string()).await?;
            return Ok(());
        }
    };

    // Photos always go to Tesseract (no PDF layer)
    let ocr = ocr::extract_text(data.clone(), Some("image/jpeg"), &file_name).await;

    let now = Local::now();
    let folder_path = format!("{}/{:02}", now.year(), now.month());

    let upload_result = {
        use bytes::Bytes;
        let client = match OneDriveClient::from_env() {
            Ok(c) => c,
            Err(e) => {
                error!(error = %e, "OneDrive client init failed");
                send_error(&bot, &msg, &file_name, &e.to_string()).await?;
                return Ok(());
            }
        };
        client.upload(Bytes::from(data), &folder_path, &file_name).await
    };

    match upload_result {
        Ok(url) => {
            info!(file_name = %file_name, url = %url, "Photo uploaded successfully");

            let rec = DocumentRecord {
                telegram_message_id: msg.id.0 as i64,
                telegram_chat_id: msg.chat.id.0,
                telegram_thread_id: msg.thread_id.map(|t| t.0 .0 as i64),
                sender_name: from,
                sender_user_id: user_id,
                file_name: file_name.clone(),
                file_size: photo.file.size as i64,
                mime_type: Some("image/jpeg".to_string()),
                onedrive_path: folder_path.clone(),
                onedrive_url: url.clone(),
                ocr_text: if ocr.text.is_empty() { None } else { Some(ocr.text) },
                is_digital: false,
            };
            if let Err(e) = db::insert_document(&pool, &rec).await {
                error!(error = %e, "Failed to save photo metadata to DB");
            }

            let ocr_line = if cfg!(feature = "ocr") {
                "\n🔍 Text extracted via OCR"
            } else {
                ""
            };

            bot.send_message(
                msg.chat.id,
                format!(
                    "✅ Done! 🖼 <b>{}</b> saved to OneDrive.\n📁 Location: <code>{}</code>\n🔗 <a href=\"{}\">Open file</a>{}",
                    escape_html(&file_name),
                    escape_html(&folder_path),
                    escape_html(&url),
                    ocr_line,
                ),
            )
            .parse_mode(ParseMode::Html)
            .reply_parameters(ReplyParameters::new(msg.id))
            .await?;
        }
        Err(e) => {
            error!(file_name = %file_name, error = %e, "Upload failed");
            send_error(&bot, &msg, &file_name, &e.to_string()).await?;
        }
    }

    Ok(())
}

async fn handle_search(
    bot: Bot,
    msg: Message,
    whitelist: Whitelist,
    pool: DbPool,
) -> ResponseResult<()> {
    if !check_whitelist(&msg, &whitelist) {
        return Ok(());
    }

    // Parse query: "/search foo bar" or "/search@botname foo bar"
    let raw = msg.text().unwrap_or("");
    let query: &str = raw
        .splitn(2, ' ')
        .nth(1)
        .map(str::trim)
        .unwrap_or("");

    if query.is_empty() {
        bot.send_message(
            msg.chat.id,
            "🔎 Usage: <code>/search &lt;keywords&gt;</code>",
        )
        .parse_mode(ParseMode::Html)
        .reply_parameters(ReplyParameters::new(msg.id))
        .await?;
        return Ok(());
    }

    info!(from = %sender_name(&msg), query = %query, "Search requested");

    match db::search_documents(&pool, query).await {
        Ok(results) if results.is_empty() => {
            bot.send_message(
                msg.chat.id,
                format!("🔍 No documents found for <b>{}</b>.", escape_html(query)),
            )
            .parse_mode(ParseMode::Html)
            .reply_parameters(ReplyParameters::new(msg.id))
            .await?;
        }
        Ok(results) => {
            let mut lines = format!(
                "🔍 Found <b>{}</b> result{} for <b>{}</b>:\n\n",
                results.len(),
                if results.len() == 1 { "" } else { "s" },
                escape_html(query),
            );
            for (i, r) in results.iter().enumerate() {
                lines.push_str(&format!(
                    "{}. 📄 <a href=\"{}\">{}</a>\n   👤 {}  📅 {}\n\n",
                    i + 1,
                    escape_html(&r.onedrive_url),
                    escape_html(&r.file_name),
                    escape_html(&r.sender_name),
                    fmt_date(&r.uploaded_at),
                ));
            }
            bot.send_message(msg.chat.id, lines.trim_end())
                .parse_mode(ParseMode::Html)
                .reply_parameters(ReplyParameters::new(msg.id))
                .await?;
        }
        Err(e) => {
            error!(error = %e, "Search query failed");
            bot.send_message(msg.chat.id, "❌ Search failed, please try again.")
                .reply_parameters(ReplyParameters::new(msg.id))
                .await?;
        }
    }

    Ok(())
}

// ── Internal utilities ────────────────────────────────────────────────────────

async fn download_file(bot: &Bot, file_id: &str) -> Result<Vec<u8>> {
    let tg_file = bot.get_file(file_id).await?;
    let mut data: Vec<u8> = Vec::new();
    bot.download_file(&tg_file.path, &mut data).await?;
    info!(size_bytes = data.len(), "Downloaded from Telegram");
    Ok(data)
}

async fn send_error(
    bot: &Bot,
    msg: &Message,
    file_name: &str,
    error: &str,
) -> ResponseResult<()> {
    bot.send_message(
        msg.chat.id,
        format!(
            "❌ Failed to process <b>{}</b>\n<code>{}</code>",
            escape_html(file_name),
            escape_html(error),
        ),
    )
    .parse_mode(ParseMode::Html)
    .reply_parameters(ReplyParameters::new(msg.id))
    .await?;
    Ok(())
}
