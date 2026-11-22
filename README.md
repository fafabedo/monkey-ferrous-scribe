# Monkey Ferrous Scribe

CSV import/export microservice for the Monkey Library platform. Accepts CSV files via Vault, bulk-upserts rows into the `collections` table, and exports space collections back as CSV.

For full feature and API documentation see [docs/ferrus-scribe/ferrus-scribe.md](docs/ferrus-scribe/ferrus-scribe.md).

---

## Requirements

- Rust 1.87+
- A running [Monkey Vault](https://github.com/fafabedo/monkey-rust-vault) instance (file resolution)
- Supabase project with the `monkey_vault` schema exposed and the `collections` / `import_jobs` tables in `public`
- AWS credentials (for S3-backed vault buckets)

---

## Local setup

```bash
git clone git@github.com:fafabedo/monkey-rust-ferrous-scribe.git
cd monkey-rust-ferrous-scribe

cp .env.example .env
# edit .env with real values

cargo run
```

### Environment variables

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `BIND_ADDR` | No | `127.0.0.1:4200` | HTTP bind address |
| `SUPABASE_URL` | Yes | — | Supabase project URL |
| `SUPABASE_SERVICE_KEY` | Yes | — | Service-role key (bypasses RLS) |
| `AWS_ACCESS_KEY_ID` | No* | — | AWS access key |
| `AWS_SECRET_ACCESS_KEY` | No* | — | AWS secret key |
| `AWS_REGION` | No | `us-east-1` | AWS region |
| `PROCESSOR_ID` | No* | — | Slug of this machine in `public.processor` — required only when vault files use local mounts (`temp://`, `queue://`, etc.) |
| `RUST_LOG` | No | `monkey_ferrous_scribe=debug` | Log level filter |

*AWS credentials are only needed when vault files are stored in S3-backed buckets.

### Verify it's running

```bash
curl http://localhost:4200/health
# ok
```

---

## Build for production

```bash
cargo build --release
./target/release/monkey-ferrous-scribe
```

### Docker

```bash
docker build -t monkey-ferrous-scribe:latest .
docker run -p 4200:4200 --env-file .env monkey-ferrous-scribe:latest
```

---

## Deploy

Deployments use [Deployer](https://deployer.org/) (`deploy.php`). Make sure Deployer is installed globally:

```bash
composer global require deployer/deployer
```

### Staging

```bash
dep deploy staging
```

- Host: `athens-temporary.venux-channel.com`
- Path: `/home/fabricio/Apps/monkey-ferrous-scribe`
- SSH key: `~/.ssh/id_rsa`

### Production

```bash
dep deploy prod
```

- Host: `scribe.monkeylibrary.app`
- Path: `/home/fabricio/Apps/monkey-ferrous-scribe`
- SSH key: `~/.ssh/id_ed25519`

### What the deploy does

1. Pulls the latest code from `main`
2. Runs `bash install.sh` on the remote (compiles the release binary)
3. Symlinks the new release
4. Restarts the `monkey-ferrous-scribe` systemd service
5. Keeps the last 3 releases for rollback

The deploy host needs a C build toolchain before the first deployment because some Rust dependencies compile native build scripts. On Debian or Ubuntu, install it once with `sudo apt-get update && sudo apt-get install -y build-essential`.

The deploy user also needs passwordless permission to restart this service, since Deployer runs without an interactive terminal. On the `prod` and `prod2` servers, add `webdeploy ALL=(root) NOPASSWD: /usr/bin/systemctl restart monkey-ferrous-scribe` to `/etc/sudoers.d/monkey-ferrous-scribe`; on staging, use `fabricio` as the username. Create or edit the file with `sudo visudo -f /etc/sudoers.d/monkey-ferrous-scribe`. Confirm the systemctl path with `command -v systemctl` and use that path in the rule. The deploy task uses `sudo -n` and will fail immediately if this permission is missing.

For the `prod2` host (`34.224.173.177`), install the service unit once from `server/monkey-ferrous-scribe.prod2.service`:

```bash
sudo install -m 0644 server/monkey-ferrous-scribe.prod2.service /etc/systemd/system/monkey-ferrous-scribe.service
sudo systemctl daemon-reload
sudo systemctl enable --now monkey-ferrous-scribe
```

The unit runs as `webdeploy` and expects the shared `.env` file under the configured deploy path. The sudoers rule above permits subsequent restarts during deploys.

### Rollback

```bash
dep rollback staging
dep rollback prod
```

---

## Quick API reference

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/health` | Health check |
| `POST` | `/import` | Enqueue a CSV import job |
| `GET` | `/import/status?job_id=<uuid>` | Poll import job progress |
| `POST` | `/export` | Export collections as CSV |

See [docs/ferrus-scribe/ferrus-scribe.md](docs/ferrus-scribe/ferrus-scribe.md) for request/response shapes, CSV field definitions, and usage examples.
