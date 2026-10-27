# Monkey Ferrous Scribe

A Rust-based backend service for CSV import/export operations in the Monkey Library system. It handles bulk data ingestion from AWS S3 into Supabase, exports space collections as CSV, and maintains a migration log for audit trails and undo support.

## Features

- **CSV Import** — Download a CSV from S3, parse it, upsert rows into the `collections` table, and track progress via an async job queue.
- **CSV Export** — Fetch all collections for a space and stream them back as a CSV response.
- **Async Job Queue** — MPSC channel with a 64-slot buffer; a single background worker processes jobs sequentially so the HTTP response is always immediate.
- **Migration Logging** — Each import records every insert/update operation (with previous state) in a `migration_log` column, enabling audit trails and rollback.
- **S3 Cleanup** — Uploaded CSVs are deleted from S3 after a successful import.
- **Structured Logging** — HTTP tracing via `tower-http` and configurable log levels via `RUST_LOG`.
- **Docker Support** — Multi-stage Dockerfile for lean production images.

## Endpoints

### `GET /health`
Health check.

**Response:** `200 OK` — `ok`

---

### `POST /import`
Enqueue a CSV import job.

**Request body:**
```json
{
  "space_id": "uuid",
  "user_id": "uuid",
  "storage_file_id": "path/to/file.csv"
}
```

**Response:**
```json
{
  "job_id": "uuid"
}
```

Use the returned `job_id` to poll status.

---

### `GET /import/status?job_id=<uuid>`
Poll the status of an import job.

**Response:**
```json
{
  "job_id": "uuid",
  "status": "queued | processing | done | failed",
  "total_rows": 250,
  "processed": 120,
  "error_msg": null
}
```

---

### `POST /export`
Export all collections for a space as CSV.

**Request body:**
```json
{
  "space_id": "uuid",
  "user_id": "uuid"
}
```

**Response:** `200 OK` — CSV plaintext with headers:
```
id,title,studio,performers,tags
```

- `performers` values are pipe-delimited (e.g. `Alice|Bob`)
- `tags` values are comma-delimited (e.g. `action,drama`)

---

## CSV Format

The import CSV must use the following columns (all optional except as noted):

| Column | Required | Notes |
|--------|----------|-------|
| `id` | No | UUID — if present, the row is **updated**; if absent, a new record is **inserted** |
| `title` | Yes | |
| `studio` | No | |
| `performers` | No | Pipe-delimited: `Alice\|Bob` |
| `tags` | No | Comma-delimited: `action,drama` |

## Setup

### Prerequisites

- [Rust](https://rustup.rs/) 1.87+
- A [Supabase](https://supabase.com/) project with the tables below
- An AWS S3 bucket for CSV uploads
- AWS credentials (key/secret or a named profile)

### 1. Clone and configure environment

```bash
git clone <repo-url>
cd monkey-rust-ferrous-scribe

cp .env.example .env
```

Edit `.env` with your values:

```dotenv
BIND_ADDR=127.0.0.1:4200

# Supabase
SUPABASE_URL=https://your-project.supabase.co
SUPABASE_SERVICE_KEY=your-service-role-key

# AWS S3
S3_BUCKET=your-bucket-name
AWS_ACCESS_KEY_ID=your-key-id
AWS_SECRET_ACCESS_KEY=your-secret
AWS_REGION=us-east-1
```

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `BIND_ADDR` | No | `127.0.0.1:4200` | HTTP server bind address |
| `SUPABASE_URL` | Yes | — | Supabase project URL |
| `SUPABASE_SERVICE_KEY` | Yes | — | Service role key (bypasses RLS) |
| `S3_BUCKET` | Yes | — | S3 bucket name for CSV uploads |
| `AWS_ACCESS_KEY_ID` | No* | — | AWS access key |
| `AWS_SECRET_ACCESS_KEY` | No* | — | AWS secret key |
| `AWS_REGION` | No | `us-east-1` | AWS region |

*AWS credentials can also be provided via a named profile or instance role.

### 2. Create database tables

Run the following SQL in your Supabase project (SQL Editor or migration tool):

```sql
CREATE TABLE import_jobs (
  id                uuid PRIMARY KEY,
  user_id           uuid NOT NULL,
  space_id          uuid NOT NULL,
  storage_file_id   text NOT NULL,
  status            text CHECK (status IN ('queued', 'processing', 'done', 'failed')),
  total_rows        integer,
  processed         integer DEFAULT 0,
  error_msg         text,
  migration_log     jsonb,
  created_at        timestamp with time zone,
  updated_at        timestamp with time zone
);

CREATE TABLE collections (
  id          uuid PRIMARY KEY,
  space_id    uuid NOT NULL,
  title       text,
  studio      text,
  performers  text,
  tags        text,
  created_at  timestamp with time zone,
  updated_at  timestamp with time zone
);
```

### 3. Build and run

```bash
# Development
cargo run

# Optimized release build
cargo build --release
./target/release/monkey-ferrous-scribe
```

Verify the service is up:

```bash
curl http://localhost:4200/health
# ok
```

### 4. Docker

```bash
docker build -t monkey-ferrous-scribe:latest .
docker run -p 4200:4200 --env-file .env monkey-ferrous-scribe:latest
```

## Architecture

```
HTTP Request
     │
     ▼
Axum Handler
     │
     ├─── Validates request
     ├─── Creates job record in Supabase (status: queued)
     ├─── Sends job to MPSC channel (64-slot buffer)
     └─── Returns job_id immediately
                      │
                      ▼
            Background Worker (single tokio task)
                      │
                      ├─── Fetches CSV from S3
                      ├─── Parses rows
                      ├─── Upserts into collections table
                      ├─── Builds migration_log
                      ├─── Deletes CSV from S3
                      └─── Updates job status → done / failed
```

## Dependencies

| Crate | Purpose |
|-------|---------|
| `axum` | Web framework and routing |
| `tokio` | Async runtime |
| `serde` / `serde_json` | Serialization |
| `csv` | CSV parsing and writing |
| `uuid` | UUID generation |
| `chrono` | DateTime handling |
| `reqwest` | HTTP client for Supabase REST API |
| `object_store` | AWS S3 abstraction |
| `tower` / `tower-http` | Middleware and HTTP tracing |
| `tracing` / `tracing-subscriber` | Structured logging |
| `thiserror` | Error type macros |
| `dotenvy` | `.env` file loading |

## Logging

Log level is controlled by the `RUST_LOG` environment variable (defaults to `debug`):

```bash
RUST_LOG=info cargo run
```
