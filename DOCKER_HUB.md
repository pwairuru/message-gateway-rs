# message-gateway-rs

Rust build of the message-gateway SMS API. Drop-in replacement for the Python image: same routes, same request and response shapes, same status codes. Point it at your existing `messagegateway` database and keep your callers as they are.

## What is inside

One static musl binary built with `rust:1-bookworm`, running on `alpine:3.21` as non-root `app`. SQLx migrations are embedded in the binary and applied at startup, so no init step is needed. A `curl` health probe backs the container healthcheck, and the service listens on 9191 (`HOST`/`PORT`).

## Tags

| Tag | Meaning |
|---|---|
| `wairuru/message-gateway-rs:1.0.1` | This build, stated exactly. Use this in production |
| `wairuru/message-gateway-rs:latest` | Same image, floating (rebuilds move it) |

## Run

```bash
docker pull wairuru/message-gateway-rs:1.0.1
docker run -d --name gateway \
  -e DATABASE_URL=postgres://messagegateway:password@db:5432/messagegateway \
  -p 9191:9191 \
  wairuru/message-gateway-rs:1.0.1
curl localhost:9191/health   # {"status":"ok"}
```

With compose (app plus Postgres 19):

```bash
POSTGRES_PASSWORD=password docker compose up --build -d
```

The container migrates the schema itself on boot, then serves on 9191.

## Configuration

Every setting is an environment variable. Only `DATABASE_URL` has to point somewhere real.

| Variable | Default |
|---|---|
| `DATABASE_URL` | `postgresql+psycopg://messagegateway:password@localhost:5432/messagegateway` |
| `APP_ENV` | `development` |
| `HOST` / `PORT` | `0.0.0.0` / `9191` |
| `LOG_LEVEL` / `LOG_DIR` | `INFO` / `/var/log/message-gateway` |
| `CORS_ALLOWED_ORIGINS` | empty (deny all) |
| `RETRY_POLL_INTERVAL_SECONDS` / `RETRY_WORKER_ENABLED` / `MAX_RETRY_COUNT` | `300` / `true` / `10` |
| `PROVIDER_HTTP_TIMEOUT` | `10.0` |
| `POSTGRES_PASSWORD` | `password` (compose database only) |

## API sketch

`POST /tenants` creates a tenant and returns its app key. Pass `Fineract-Platform-TenantId` and `Fineract-Tenant-App-Key` on the rest: bridge CRUD at `/smsbridges`, sending at `/sms` and `/sms/send` (202, empty body), delivery states at `/sms/report`, one message at `/sms/details/{internalId}`, retries at `/sms/retry/mark` and `/sms/retry/execute`, liveness at `/health`.

```bash
# tenant (response body is the app key)
curl -X POST localhost:9191/tenants \
  -H 'Content-Type: application/json' \
  -d '{"tenantId":"my-tenant","description":"my first tenant"}'

# send through bridge 1
curl -X POST localhost:9191/sms \
  -H 'Content-Type: application/json' \
  -H 'Fineract-Platform-TenantId: my-tenant' \
  -H 'Fineract-Tenant-App-Key: <app-key>' \
  -d '[{"internalId": 999, "mobileNumber": "+254700000000", "message": "hello", "bridgeId": 1}]'

# mark failures and resend
curl -X POST localhost:9191/sms/retry/mark \
  -H 'Content-Type: application/json' \
  -H 'Fineract-Platform-TenantId: my-tenant' \
  -H 'Fineract-Tenant-App-Key: <app-key>' \
  -d '{"all_failed": true}'
curl -X POST localhost:9191/sms/retry/execute \
  -H 'Fineract-Platform-TenantId: my-tenant' \
  -H 'Fineract-Tenant-App-Key: <app-key>'
```

Providers: `Dummy` (simulated), `routemobile`, `generic` (multipart form POST), `textsms`. See the repo README for the full table, retry behavior, logging, and the provider authoring guide.

## Sources

Source and full docs: https://github.com/pwairuru/message-gateway-rs
