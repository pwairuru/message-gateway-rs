# message-gateway-rs

Rust port of the `py-message-gateway` SMS gateway (REST API that sends SMS through pluggable provider backends). Same routes, same JSON shapes, same status codes, so existing callers work without changes.

Stack: Axum, Tokio, SQLx (Postgres), reqwest with rustls. One static musl binary, one process.

## Run

Local:

```bash
cp .env.example .env   # set DATABASE_URL
cargo run
```

Docker (Hub image):

```bash
docker pull wairuru/message-gateway-rs:1.0.1
docker run -e DATABASE_URL=postgres://user:pass@host:5432/messagegateway -p 9191:9191 wairuru/message-gateway-rs:1.0.1
curl localhost:9191/health   # {"status":"ok"}
```

Build from source instead:

```bash
docker build -t message-gateway-rs .
docker run -e DATABASE_URL=postgres://user:pass@host:5432/messagegateway -p 9191:9191 message-gateway-rs
curl localhost:9191/health   # {"status":"ok"}
```

Compose (app + Postgres 19):

```bash
cp .env.example .env   # set POSTGRES_PASSWORD for real deploys
docker compose up --build
curl localhost:9191/health
```

On startup the binary applies the embedded sqlx migrations, then listens on `HOST:PORT` (default `0.0.0.0:9191`). Migrations live in `migrations/`, translated from the Python alembic revisions, seeds included.

## API

Auth headers on every route except `POST /tenants` and `GET /health`: `Fineract-Platform-TenantId`, `Fineract-Tenant-App-Key`. Missing headers give 401, bad credentials give 401 with `{"detail":"Invalid credentials"}`.

| Method | Path | Status | Notes |
|---|---|---|---|
| POST | `/tenants` | 201 | body is the raw app key as JSON string; duplicate tenant gives 409 |
| POST | `/smsbridges` | 201 | returns bridge id |
| PUT | `/smsbridges/{id}` | 200 | partial update, returns id |
| DELETE | `/smsbridges/{id}` | 200 | returns id |
| GET | `/smsbridges` | 200 | list for this tenant |
| GET | `/smsbridges/{id}` | 200 | 404 `Bridge {id} not found` when missing |
| POST | `/sms` | 202 | empty body; max 100 messages or 422 |
| POST | `/sms/send` | 202 | empty body; accepts optional `x-orchestrator` header |
| POST | `/sms/report` | 200 | list of delivery states; max 500 ids or 422 |
| GET | `/sms/details/{internalId}` | 200 | 404 when missing |
| POST | `/sms/retry/mark` | 200 | `{"marked":n}`; needs `message_ids` or `all_failed` or 422 |
| POST | `/sms/retry/execute` | 200 | `{"total","succeeded","failed"}` |
| GET | `/health` | 200 | `{"status":"ok"}` |

Phone numbers accept an optional leading `+` plus spaces, brackets and dashes, 7 to 15 digits; anything else is 422. A trailing slash on any path returns a 307 redirect. CORS is deny-by-default; set `CORS_ALLOWED_ORIGINS` to allow origins.

## Examples

Create a tenant (the response body is the app key, save it):

```bash
curl -X POST localhost:9191/tenants \
  -H 'Content-Type: application/json' \
  -d '{"tenantId":"my-tenant","description":"my first tenant"}'
```

Send messages through bridge 1 (headers use the tenant id and key):

```bash
curl -X POST localhost:9191/sms \
  -H 'Content-Type: application/json' \
  -H 'Fineract-Platform-TenantId: my-tenant' \
  -H 'Fineract-Tenant-App-Key: <app-key>' \
  -d '[{"internalId": 999, "mobileNumber": "+254700000000", "message": "hello", "bridgeId": 1}]'
```

With the `Dummy` provider the message text decides the outcome: `DELIVERED` (or anything else) delivers, `FAILED` fails, `PENDING` stays queued, `WAITING` stays sent. Use that to exercise retries:

```bash
# fail one on purpose
curl -X POST localhost:9191/sms \
  -H 'Content-Type: application/json' \
  -H 'Fineract-Platform-TenantId: my-tenant' \
  -H 'Fineract-Tenant-App-Key: <app-key>' \
  -d '[{"internalId": 999, "mobileNumber": "+254700000000", "message": "FAILED test", "bridgeId": 1}]'

# mark every failed message for retry (or pass {"message_ids": [1, 2, 3]})
curl -X POST localhost:9191/sms/retry/mark \
  -H 'Content-Type: application/json' \
  -H 'Fineract-Platform-TenantId: my-tenant' \
  -H 'Fineract-Tenant-App-Key: <app-key>' \
  -d '{"all_failed": true}'

# resend now (the background worker does this on its own timer too)
curl -X POST localhost:9191/sms/retry/execute \
  -H 'Fineract-Platform-TenantId: my-tenant' \
  -H 'Fineract-Tenant-App-Key: <app-key>'

# check delivery states
curl -X POST localhost:9191/sms/report \
  -H 'Content-Type: application/json' \
  -H 'Fineract-Platform-TenantId: my-tenant' \
  -H 'Fineract-Tenant-App-Key: <app-key>' \
  -d '[999]'
```

The same marking works in SQL:

```sql
UPDATE m_outbound_messages SET retry_status = 'pending'
WHERE delivery_status = 400 AND tenant_id = <tenant_id>;
```

## Providers

| Key | Backend | Config keys on the bridge |
|---|---|---|
| `Dummy` | simulated, keyword driven (`DELIVERED`, `FAILED`, `PENDING`, `WAITING`) | none |
| `routemobile` | RouteMobile HTTP API, form-encoded POST | `server`, `username`, `password`, `type`, `dlr`, `source` |
| `generic` | multipart form POST to any `server` URL (fields `phone`, `message`, `cashflowSummary`) | `server`, `cashflowSummary` |
| `textsms` | TextSMS HTTP API, GET with query params | `domain`, `apikey`, `partnerid`, `shortcode` |

`"generic"` names the multipart form provider. To add a provider, implement the three `Provider` trait methods in a new file under `src/providers/` and register one line in `src/providers/mod.rs`; see [ADD_PROVIDER.md](ADD_PROVIDER.md).

## Retry

Failed messages (`delivery_status = 400`) can be marked with `POST /sms/retry/mark` (`message_ids` or `all_failed`) and resent with `POST /sms/retry/execute`. A background worker does the same on a timer when `RETRY_WORKER_ENABLED=true`, every `RETRY_POLL_INTERVAL_SECONDS`, up to `MAX_RETRY_COUNT` attempts per message.

Two behaviors match the reference implementation exactly: the send path records 200 once the provider returns without throwing (even if the provider reported 400), and retry always bumps the attempt count and timestamp, including on success.

## Configuration

All settings are environment variables with defaults (`src/config.rs`). `DATABASE_URL` also accepts the Python form `postgresql+psycopg://` and converts it. `GUNICORN_WORKERS` is accepted for parity and ignored (single process, Tokio handles concurrency).

| Variable | Default | Purpose |
|---|---|---|
| `DATABASE_URL` | `postgresql+psycopg://messagegateway:password@localhost:5432/messagegateway` | database to migrate and use |
| `APP_ENV` | `development` | label shown in logs and banner |
| `DEBUG` | `false` | extra debug output |
| `HOST` | `0.0.0.0` | bind interface |
| `PORT` | `9191` | bind port (also the container port) |
| `GUNICORN_WORKERS` | `2` | parity only, no effect |
| `CORS_ALLOWED_ORIGINS` | _(empty)_ | comma separated origins; empty means deny all |
| `LOG_LEVEL` | `INFO` | `DEBUG`, `INFO`, `WARNING`, `ERROR` |
| `LOG_DIR` | `/var/log/message-gateway` | `app.log` lives here, 10 MB rotation, keeps 5 |
| `RETRY_POLL_INTERVAL_SECONDS` | `300` | worker tick interval |
| `RETRY_WORKER_ENABLED` | `true` | `false` disables the background worker |
| `MAX_RETRY_COUNT` | `10` | attempts before a message is skipped |
| `PROVIDER_HTTP_TIMEOUT` | `10.0` | seconds for provider HTTP calls |
| `POSTGRES_PASSWORD` | `password` | compose only, database password |

## Logging

One logger (`src/logging.rs`), used everywhere through `tracing` macros. Every event goes to both the console and `$LOG_DIR/app.log`. The console is colored, the file is plain text with the same timestamped format. Request lines carry method, masked path, status and elapsed time; secrets in URLs are masked. Startup prints a box with every setting (passwords masked) and shutdown prints a matching note.

## Tests

```bash
cargo test                                  # unit tests, no database needed
TEST_DATABASE_URL=postgres://user:pass@localhost:5432/messagegateway_test cargo test
```

`tests/compat_api.rs` walks every route against a spawned binary, `tests/compat_providers.rs` checks each provider against mocked HTTP, `tests/compat_phone_masking.rs` covers number and masking rules. `tests/README.md` maps each test to the Python suite and explains the setup.

## Host install (systemd)

`deploy/message-gateway-rs.service` runs the release binary as a service. Copy it to `/etc/systemd/system/`, put secrets in `/etc/message-gateway-rs/env` (mode 600), adjust paths, then:

```bash
systemctl daemon-reload
systemctl enable --now message-gateway-rs
journalctl -u message-gateway-rs -f
```

## Image size

Multi-stage build: `rust:1-bookworm` compiles a static musl binary, `alpine:3.21` runs it as non-root `app` with a shell and `curl` for the `GET /health` check. About 36 MB, next to about 349 MB for the Python image.

## License

MIT, see [LICENSE](LICENSE).
