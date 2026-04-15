# ── Build stage ────────────────────────────────────────────────────────────────
FROM rust:1.87-slim AS builder

WORKDIR /app

# BUILD_FEATURES controls which Cargo features are compiled in.
# Pass --build-arg BUILD_FEATURES=ocr (or set in docker-compose) to enable OCR.
ARG BUILD_FEATURES=""

# Base build-time deps always needed
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    libssl-dev \
    libsqlite3-dev \
    && rm -rf /var/lib/apt/lists/*

# Extra deps only needed when OCR is compiled in
RUN if [ -n "$BUILD_FEATURES" ] && echo "$BUILD_FEATURES" | grep -q "ocr"; then \
      apt-get update && apt-get install -y --no-install-recommends \
        libtesseract-dev \
        libleptonica-dev \
        clang \
      && rm -rf /var/lib/apt/lists/*; \
    fi

# Cache dependencies separately from source.
# Build a stub binary first so cargo fetches and compiles all deps.
# The stub build is allowed to fail (|| true) — the real build below will catch real errors.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && \
    if [ -n "$BUILD_FEATURES" ]; then \
      cargo build --release --features "$BUILD_FEATURES" 2>/dev/null || true; \
    else \
      cargo build --release 2>/dev/null || true; \
    fi && \
    rm -rf src

# Build the real application
COPY src ./src
RUN touch src/main.rs && \
    if [ -n "$BUILD_FEATURES" ]; then \
      cargo build --release --features "$BUILD_FEATURES"; \
    else \
      cargo build --release; \
    fi

# ── Runtime stage ───────────────────────────────────────────────────────────────
FROM debian:bookworm-slim

ARG BUILD_FEATURES=""

# Base runtime deps always needed
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    libsqlite3-0 \
    && rm -rf /var/lib/apt/lists/*

# Tesseract runtime + language packs — only when OCR feature is enabled
RUN if [ -n "$BUILD_FEATURES" ] && echo "$BUILD_FEATURES" | grep -q "ocr"; then \
      apt-get update && apt-get install -y --no-install-recommends \
        tesseract-ocr \
        tesseract-ocr-eng \
        tesseract-ocr-ces \
        tesseract-ocr-slk \
        tesseract-ocr-deu \
        libtesseract-dev \
      && rm -rf /var/lib/apt/lists/*; \
    fi

WORKDIR /app

# Data directory for SQLite (overlaid by a named volume at runtime)
RUN mkdir -p data

COPY --from=builder /app/target/release/expense_document_uploader .

# Drop to non-root
RUN useradd -m botuser && chown -R botuser:botuser /app
USER botuser

CMD ["./expense_document_uploader"]
