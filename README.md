# Expense Document Uploader

A Telegram bot written in Rust that automatically uploads any file or photo sent to a configured group topic to **OneDrive Business**, organised by year and month. Optionally extracts text via OCR and stores document metadata in a local SQLite database that can be searched directly from the Telegram chat.

Example: a file sent on 15 April 2026 lands at:
```
/Expenses/2026/04/receipt.pdf
```

---

## How it works

1. You (or anyone in the allowed group topic) send a file or photo.
2. The bot reacts with 👀 to acknowledge receipt.
3. It downloads the file from Telegram.
4. **If the `ocr` feature is enabled:**
   - PDF files → text layer extracted first (digital-born detection).
   - If the text layer is too short (< 50 chars) the file is treated as scanned and Tesseract runs instead.
   - Photos → always go to Tesseract (eng + ces + slk + deu).
5. The file is uploaded to OneDrive Business via the Microsoft Graph API.
6. Metadata (filename, sender, OneDrive link, extracted text, …) is saved to a SQLite database.
7. The bot replies with a success message and a direct OneDrive link.
8. Users can search previously uploaded documents with `/search <keywords>`.

---

## Feature flags

The OCR pipeline is an **optional Cargo feature** called `ocr`. Building without it produces a smaller binary and Docker image with no Tesseract dependency.

| Feature | Behaviour |
|---|---|
| *(default — no flag)* | Upload + metadata DB + search by filename/sender. No OCR. |
| `ocr` | Adds PDF text extraction and Tesseract OCR (eng, ces, slk, deu). |

Controlled in `docker-compose.yml`:
```yaml
build:
  args:
    BUILD_FEATURES: "ocr"   # remove or leave empty to disable
```

For local builds:
```bash
cargo build --release              # without OCR
cargo build --release --features ocr  # with OCR (requires Tesseract headers)
```

---

## Project structure

```
expense_document_uploader/
├── src/
│   ├── main.rs          # Bot setup, handlers, dependency wiring
│   ├── onedrive.rs      # Microsoft Graph API client (auth + upload)
│   ├── db.rs            # SQLite pool, schema migration, insert, FTS5 search
│   ├── ocr.rs           # PDF text extraction + Tesseract fallback (ocr feature)
│   └── whitelist.rs     # User / chat / thread allowlist
├── Cargo.toml           # Dependencies and feature definitions
├── Dockerfile           # Multi-stage build; adapts to BUILD_FEATURES arg
├── docker-compose.yml   # Service, named volume for SQLite, build args
├── .env.example         # Template for all environment variables
├── .dockerignore
└── README.md
```

### Key dependencies

| Crate | Purpose |
|---|---|
| `teloxide` | Telegram Bot API framework |
| `reqwest` | HTTP client for Microsoft Graph API |
| `sqlx` | Async SQLite pool and queries |
| `chrono` | Date/time for folder paths and DB timestamps |
| `tokio` | Async runtime |
| `anyhow` | Error handling |
| `dotenvy` | Load `.env` at startup |
| `tracing` | Structured logging |
| `pdf-extract` *(ocr)* | Pure-Rust PDF text layer extraction |
| `leptess` *(ocr)* | Tesseract OCR FFI bindings |

---

## Environment variables

Copy `.env.example` to `.env` and fill in every value:

```bash
cp .env.example .env
```

### Telegram

| Variable | Description |
|---|---|
| `TELOXIDE_TOKEN` | Bot token from `@BotFather` |

### Azure / OneDrive

| Variable | Description |
|---|---|
| `AZURE_TENANT_ID` | Azure AD tenant ID (GUID) |
| `AZURE_CLIENT_ID` | App registration client ID (GUID) |
| `AZURE_CLIENT_SECRET` | App registration client secret value |
| `ONEDRIVE_DRIVE_ID` | Drive ID of the target OneDrive Business drive (see below) |
| `ONEDRIVE_ROOT_PATH` | Root folder on that drive, e.g. `/Expenses` (leading slash required) |

### Whitelist (optional)

| Variable | Description |
|---|---|
| `ALLOWED_USER_IDS` | Comma-separated Telegram user IDs. Empty = all users. |
| `ALLOWED_CHAT_IDS` | Comma-separated chat/group IDs. Empty = all chats. |
| `ALLOWED_THREAD_IDS` | Comma-separated topic/thread IDs. Empty = all topics. |

### Database

| Variable | Description |
|---|---|
| `DB_PATH` | Path to the SQLite file inside the container (default: `/app/data/bot.db`) |

### OCR (only relevant when `ocr` feature is enabled)

| Variable | Description |
|---|---|
| `TESSDATA_PREFIX` | Path to Tesseract language data. Default on Debian bookworm: `/usr/share/tesseract-ocr/5/tessdata` |

---

## Prerequisites

### 1 — Telegram bot

1. Message `@BotFather` → `/newbot` → copy the token.
2. Add the bot to your group/channel and promote it to **admin** (required to receive all messages).
3. In BotFather: `/mybots` → your bot → **Bot Settings** → **Group Privacy** → **Turn off** (required to receive non-command messages in groups).

### 2 — Azure App Registration (OneDrive Business)

1. Azure Portal → **Azure Active Directory** → **App registrations** → **New registration**.
2. Note the **Application (client) ID** and **Directory (tenant) ID**.
3. **API permissions** → **Microsoft Graph** → **Application permissions** → add `Files.ReadWrite.All`.
4. **Grant admin consent**.
5. **Certificates & secrets** → **New client secret** → copy the value.

### Finding your Drive ID

```bash
curl -H "Authorization: Bearer <token>" \
  "https://graph.microsoft.com/v1.0/users/{user@company.com}/drive" | jq .id
```

Or use [Graph Explorer](https://developer.microsoft.com/en-us/graph/graph-explorer): `GET /v1.0/users/{user}/drive` → copy the `id` field.

### Finding IDs for the whitelist

- **Your user ID** → message `@userinfobot` in a private chat.
- **Group/chat ID** → add `@userinfobot` to the group and message it there. Group IDs are negative (e.g. `-xxxxxxxxxxx`).
- **Topic/thread ID** → from the topic link `https://t.me/c/xxxxxxxxxx/167`, the thread ID is `167`.

---

## Running locally (without Docker)

Requires Rust toolchain (`rustup`). For OCR, also requires Tesseract development headers (`libtesseract-dev`, `libleptonica-dev`, `clang` on Debian/Ubuntu).

```bash
cp .env.example .env
$EDITOR .env

# Without OCR
cargo run --release

# With OCR (requires Tesseract headers installed)
cargo run --release --features ocr
```

---

## Running with Docker Compose (recommended)

```bash
cp .env.example .env
$EDITOR .env

# Start (builds the image on first run)
docker compose up -d

# View live logs
docker compose logs -f

# Stop
docker compose down
```

To **enable OCR**, ensure `docker-compose.yml` has:
```yaml
build:
  args:
    BUILD_FEATURES: "ocr"
```

To **disable OCR**, remove the `BUILD_FEATURES` arg or leave it empty:
```yaml
build:
  args:
    BUILD_FEATURES: ""
```

After changing the feature flag, rebuild the image:
```bash
docker compose down
docker compose up -d --build
```

### Updating after a code change

```bash
docker compose down
docker compose up -d --build
```

The SQLite database is stored in a named Docker volume (`bot_data`) and **persists across rebuilds**.

---

## Searching documents

Send `/search <keywords>` in the whitelisted chat topic. The bot searches across **filename**, **sender name**, and **extracted OCR text** (when the `ocr` feature is enabled) using SQLite FTS5 full-text search. Up to 5 best-matching results are returned, each with a direct OneDrive link.

### Example queries

Search by part of a filename:
```
/search invoice
/search faktura
```

Search by month or year:
```
/search april
/search 2026
```

Search by sender name:
```
/search Josef
/search Michal
```

Search by content found in the document via OCR (requires `ocr` feature):
```
/search electricity
/search Prion tech
/search DPH
```

Combine multiple keywords (all must be present):
```
/search invoice april Josef
/search receipt 2026 fuel
```

### Example bot reply

```
🔍 Found 2 results for invoice:

1. 📄 faktura_0042.pdf
   👤 Josef Novak  📅 2026-04-10

2. 📄 invoice_march.pdf
   👤 Michal Novak  📅 2026-03-28
```

Each result links directly to the file on OneDrive.

---

## Logs

| Event | Level |
|---|---|
| Plain text message (no attachment) | `DEBUG` |
| Document or photo received | `INFO` |
| OCR completed (type + char count) | `INFO` |
| OneDrive upload started / completed | `INFO` |
| Metadata saved to DB | *(silent on success)* |
| Upload or DB failure | `ERROR` |
| Whitelist rejection | `WARN` |

Adjust verbosity with `RUST_LOG`:

```
RUST_LOG=expense_document_uploader=debug   # all events including plain messages
RUST_LOG=expense_document_uploader=info    # attachments + uploads only (default)
RUST_LOG=expense_document_uploader=warn    # errors and rejections only
```

---

## File naming

- **Documents**: the original filename as sent by the sender is preserved.
- **Photos**: saved as `photo_<telegram_file_id>.jpg`. Telegram compresses photos sent as images; send them as **files** to preserve the original quality and filename.

If a file with the same name already exists at the OneDrive path it is **replaced** (`@microsoft.graph.conflictBehavior: replace`).
