# Adding a Provider

This crate ports `py-message-gateway` providers 1:1. Each Python module in
`app/providers/impl/<name>_provider.py` maps to exactly one Rust file:
`src/providers/<name>.rs`. The registry pattern means **only two files**
are ever touched when adding a provider: the new backend file, plus a
one-line registration in `src/providers/mod.rs`.

## Steps

1. **Create `src/providers/<name>.rs`.**
   Define a struct holding the shared HTTP bundle (timeout comes from
   `PROVIDER_HTTP_TIMEOUT` via the context — never build your own client):
   ```rust
   pub struct MyProvider {
       pub ctx: ProviderContext,
   }

   impl MyProvider {
       pub fn new(ctx: ProviderContext) -> Self {
           Self { ctx }
       }
   }
   ```
   Declare it in `src/providers/mod.rs` (`pub mod myname;`) and register
   one line in `ProviderRegistry::with_all_defaults`:
   ```rust
   reg.register(Arc::new(crate::providers::myname::MyProvider::new(ctx.clone())));
   ```
   The registry key is whatever `key()` returns (e.g. `"Dummy"`,
   `"routemobile"`, `"generic"`, `"textsms"`); it must match the
   `provider_key` stored on the bridge row.

2. **Implement the 3 `Provider` trait methods.**
   - `send_message(&self, bridge: &SmsBridgeWithConfigs, message: &OutboundMessage)`
     → `Result<ProviderSendResult, ProviderError>`. Read config with
     `bridge.get_config_value("<name>")`. Normalize numbers with
     `crate::phone::normalize_phone(&n, keep_plus)` — `false` for most
     providers, `true` only when the original passes `keep_plus=True`
     (TextSMS). Report the provider outcome by RETURNING normally:
     - Provider accepted → `Ok` with `delivery_status: 200`,
       `delivered_on: Some(now)`.
     - Provider reported failure (error code, bad status, unparsable
       reply) → still `Ok`, with `delivery_status: 400` and the exact
       provider error text in `delivery_error_message`. The dispatch
       layer persists the text and (send path) forces 200, matching the
       reference implementation.
     - Only THROW (`Err`) when the reference implementation raises:
       missing bridge config → `Transport("<Name> bridge missing '<key>' config")`;
       connect/timeout inside a provider that catches them →
       `Transport("Error connecting to <Name>: {e}")`.
     - Row stamping (`submitted_on_date`, `type = "DEFAULT_TYPE"`) is the
       dispatch layer's job (`sms_service`), not the provider's.
   - `send_email(...)` → same result type. Most providers are no-ops
     (return an empty `ProviderSendResult`); Dummy additionally logs.
   - `update_status_by_message_id(&self, bridge, external_id, orchestrator)`
     → `Result<Option<i32>, ProviderError>`. Return `Ok(None)` when the
     provider has no DLR concept (Dummy/RouteMobile/Generic). Providers with
     DLR (TextSMS) return `Ok(Some(200))` / `Ok(Some(400))`, and `Ok(None)`
     — never `Err` — on missing config or any fetch/parse error.

3. **Copy strings verbatim.** Status-code tables (`_STATUS_MESSAGES`),
   error texts (`"Error connecting to <X>: {e}"`, `"... bridge missing
   '...' config"`), multipart boundaries/bodies, and quirky keys (TextSMS
   `respose-code`) must match the Python originals character-for-character.
   URL-encoding must match `urllib.parse.urlencode` (`quote_plus`: space →
   `+`, unreserved `_.-~` pass through, rest `%XX` uppercase). Keep the
   pure helpers (`status_message`, `truncate`, body builders, response
   parsers) as free functions so they are unit-testable without network.

4. **Log via `tracing` at INFO, never log secrets.** Log the provider URL
   (pass it through `crate::masking::mask_sensitive` whenever it can carry
   query secrets such as `apikey`/`partnerID`), the response code, and one
   line per message with the resulting delivery status — mirroring the
   Python `logger.info` lines. Never log raw passwords, API keys, or full
   unmasked URLs.

5. **Env/config keys.** Providers take all settings from bridge
   configurations (`get_config_value`), not env vars. The only env knob is
   the shared `PROVIDER_HTTP_TIMEOUT`, already baked into
   `ProviderContext::new()` → `ProviderContext.http`; reuse `self.ctx.http`
   for every request. Document each new `config_name` the provider reads
   (e.g. RouteMobile: `server/username/password/type/dlr/source`; Generic:
   `server/cashflowSummary`; TextSMS: `domain/apikey/partnerid/shortcode`)
   in the file's doc comment.

## Tests to add

Put unit tests in a `#[cfg(test)] mod tests` inside the same provider
file (no other file changes needed). Cover, without network access:

- Keyword/classification rules (Dummy `DELIVERED/FAILED/PENDING/WAITING`
  order, including overlap cases like `"DELIVERED ... FAILED"`).
- Status-table strings verbatim (every code in the Python table, plus the
  unknown-code fallback).
- Truncation/parsing helpers (first-4-chars slice, multipart body bytes
  vs. the Python literal, send/DLR JSON parsing incl. missing `responses`
  array and the misspelled `respose-code` key).
- Masked-URL assertions: the exact URL shape the provider logs must not
  contain raw secrets after `mask_sensitive`.
- `send_email` no-op shape and `update_status_by_message_id` returning
  `Ok(None)` where applicable.

Run `cargo build` and `cargo test providers` before opening a PR.
