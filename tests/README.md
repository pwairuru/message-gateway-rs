# Compatibility test suite (`tests/compat_*`)

Proves 1:1 parity between `message-gateway-rs` and the Python gateway in the
sibling checkout `../py-message-gateway` (never modified by this suite).

## Layout

| File | What it covers | Needs DB/server? |
|---|---|---|
| `tests/common.rs` | Shared black-box harness: spawns the compiled binary, `TEST_DATABASE_URL`, unique tenants, auth/bridge/send helpers | — (helper) |
| `tests/compat_api.rs` | Every route from the Python README table: tenants (create/duplicate-409/minimal), bridges (CRUD, 404s, isolation), `/sms` + `/sms/send` (202, batch-100 → 422), `/sms/report` (shapes, batch-500 → 422), `/sms/details` (+404), retry mark (ids/all_failed/422-neither) + execute totals, `/health`, auth (missing/bad → 401), invalid phone → 422, trailing-slash 307, CORS default-deny, error-string exactness, KNOWN QUIRKs | yes |
| `tests/compat_providers.rs` | Provider parity with mocked HTTP (`wiremock`): RouteMobile 1701→delivered + all 13 error-code strings verbatim + request shape/phone normalization, Generic success/error/unknown + non-200 + multipart shape, TextSMS misspelled `respose-code` handling + `messageid`→`external_id` + DLR paths (see TextSMS note), Dummy keywords | no (wiremock in-process) |
| `tests/compat_phone_masking.rs` | Phone (`254` rewrite, `keep_plus`, invalid chars) + masking (query-param + DB-URL) unit cases mirroring Python | no |

## Run

```bash
# 1. Make sure a Postgres is reachable and a throwaway DB exists, e.g.:
docker exec finmis116-db-1 psql -U fineract -d postgres \
  -c 'CREATE DATABASE messagegateway_test OWNER fineract'

# 2. Run the whole suite (default DB shown; NEVER point at `messagegateway`):
TEST_DATABASE_URL=postgres://fineract:dev-only-secret-12345@127.0.0.1:5434/messagegateway_test \
  cargo test

# Individual files:
cargo test --test compat_api
cargo test --test compat_providers
cargo test --test compat_phone_masking
```

Defaults: `TEST_DATABASE_URL` falls back to
`postgres://fineract:dev-only-secret-12345@127.0.0.1:5434/messagegateway_test`
(the `finmis116-db` cluster on `127.0.0.1:5434`, database
`messagegateway_test`). The harness spawns the server on a free port in
`19591..19611` with `RETRY_WORKER_ENABLED=false`, waits for `/health`, and
kills any stale harness server from a previous run via a pidfile in
`$TMPDIR`. Each test uses unique tenant ids so tests can run in parallel in
one shared database. Server stderr goes to `$TMPDIR/mgw-compat-logs/`.

## Coverage map (Python test → Rust test)

- `test_tenants.py` (3) → `compat_api::{tenant_create_returns_raw_app_key_201, tenant_create_duplicate_id_409_exact_string, tenant_create_without_description_201}`
- `test_sms_bridges.py` (6) → `compat_api::{bridge_create_201_returns_int_id, bridge_create_unauthorized_401, bridge_list_and_get_roundtrip, bridge_get_missing_404_exact_string, bridge_update_roundtrip_and_missing_404_python_string, bridge_delete_roundtrip_and_missing_404_python_string}`
- `test_sms.py` (5) → `compat_api::{sms_send_and_send_orchestrated_202, sms_send_unauthorized_401, sms_report_shape_and_details_roundtrip, sms_details_missing_404_exact_string}` (+ isolation bits in `tenant_isolation_bridges_and_messages`)
- `test_auth.py` (3) → `compat_api::{auth_wrong_key_and_wrong_tenant_401, auth_missing_headers_401_exact_string, tenant_isolation_bridges_and_messages}`
- `test_retry.py` (10: 7 service + 3 endpoint) → `compat_api::{retry_mark_validation_and_unauthorized, retry_mark_by_ids_and_all_failed_with_isolation, retry_execute_failure_then_success_with_count_bump}` (service-level mark/execute semantics exercised through the API; `retry_count`/`last_retry_at` bumps asserted)
- `test_hardening.py` (batch/404/CORS/timeout/logging/indexes) →
  - batch + 404 + no-orchestrator + CORS → `compat_api::{sms_batch_100_ok_101_rejected_both_paths, sms_report_batch_cap_500_ok_501_rejected, sms_invalid_payloads_422_not_500, bridge_update/delete_missing_404_*, sms_details_missing_404_exact_string, trailing_slash_307_redirect, cors_default_deny_no_wildcard_with_credentials}`
  - model unique/indexes → `compat_api::db_unique_and_indexes_exist`
  - provider httpx-timeout → by construction: `ProviderContext` builds one `reqwest::Client` with `PROVIDER_HTTP_TIMEOUT`; asserted implicitly by every mocked-HTTP provider test (timeouts would fail closed-port tests otherwise)
  - logging idempotency/setup → out of scope (tracing global init; noted gap)
- `test_masking.py` (3) + masking hardening (2) → `compat_phone_masking::{mask_hides_db_password, mask_hides_query_apikey, mask_no_credentials_unchanged, mask_covers_password_server_domain_params, mask_is_case_insensitive_and_keeps_others, mask_db_userinfo_keeps_user}`
- `test_providers.py` → `compat_providers::*` (normalization cases also in `compat_phone_masking::*`); in-file `src/providers/*` unit tests continue to pin the status tables and body parsers byte-for-byte
- `test_config.py` (7) → not replicated as tests (env parsing mirrors Python line-for-line in `src/config.rs`); noted gap below

## Known quirks (pinned, not fixed)

1. Initial `/sms` send forces `delivery_status = 200` whenever the provider
   returns without throwing — even `Dummy` with `FAILED` text (row keeps the
   `User requested FAILURE for testing` error message). 400s only arise from
   thrown errors (bad bridge/provider/config) — e.g. via the retry path.
   Pinned by `quirk_failed_keyword_still_200_on_initial_send`.
2. Retry always bumps `retry_count + 1` and stamps `last_retry_at`, even on
   success. Pinned by `retry_execute_failure_then_success_with_count_bump`.
3. `PUT`/`DELETE /smsbridges/{id}` on a missing bridge return 404
   `SMS bridge {id} not found` (lowercase, `SMSBridgeNotFoundException`
   text), while `GET` returns `Bridge {id} not found`. Both pinned exactly.

## Gaps (deliberate, with rationale)

- **TextSMS live HTTP round-trip** (send success/failure-code + DLR
  `DELIVERED`/other/invalid-JSON via mock server): TextSMS hardcodes
  `https://` (Python parity, `textsms_provider.py`), so a local `wiremock`
  (plain HTTP) cannot serve it. Covered instead: missing-config throw, caught
  request-error branch, DLR no-op/error branches; the JSON/`respose-code`
  parsers are pinned by in-file unit tests (`src/providers/textsms.rs`).
- **Pending (100)/150 DLR polling through the API**: unreachable — the send
  path forces 200 (quirk 1), so no 100/150 rows are ever produced via the
  API; `check_provider_statuses` logic mirrors Python line-for-line.
- **`test_config.py` env-parsing tests / logging idempotency**: config
  defaults mirror `app/core/config.py` exactly; not re-tested.
- **`tenantId: ""`**: Python accepts it, Rust rejects with 422 (stricter;
  untested either way in Python).
- **Unknown `bridgeId` on send**: Postgres enforces the `sms_bridge_id` FK,
  so the INSERT fails → 500 in both Rust and Python-on-Postgres (unhandled
  `IntegrityError` there). Pinned as 500 in `sms_invalid_payloads_422_not_500`.
  The Python test suite runs on SQLite (FKs off), where the same request
  yields 202 + a 400 row with `SMS bridge {id} not found`.
- Auth-vs-validation precedence on malformed bodies (FastAPI parses the body
  before auth; axum authenticates first in the handler): tests always pair
  valid auth with invalid payloads and vice versa, matching all Python tests.
