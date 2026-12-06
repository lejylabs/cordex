# HTTP Interactions & Serverless

Instead of (or alongside) a gateway connection, Discord can POST interactions to an HTTPS endpoint.

## Standalone Hyper server

Enable `interactions-server` on `cordex`:

```toml
cordex = { version = "0.3.2", default-features = false, features = ["interactions-server"] }
```

`InteractionEndpoint` enforces:

- Mandatory Ed25519 signature verification (`X-Signature-Ed25519` + `X-Signature-Timestamp`) on the raw request body before JSON parsing.
- Replay protection (rejects timestamps older than 5 minutes).
- Automatic `PING` → `PONG` responses.
- 1 MiB body limit (`413`), 3-second handler deadline (`503`), and `405` for non-POST requests.

See `crates/facade/examples/interactions_http.rs`.

## Inside Axum (`cordex-axum`)

Use `cordex-axum` to mount Discord HTTP interactions on an existing Axum router:

- `VerifiedInteraction`: extractor that verifies Ed25519 signatures and timestamp freshness before deserializing `Interaction`.
- `interactions_router(public_key, handler)`: handles `PING` → `PONG` automatically and forwards verified interactions to `handler`.
- `bot_interactions_router(public_key, Arc<OfflineBot>)`: runs your existing `Bot` / `BotModule` command, component, modal, and autocomplete handlers and returns the initial `InteractionResponse` as `200 OK` JSON (with deferred follow-ups continuing via REST).

## Cloudflare Workers (`wasm32-unknown-unknown`)

`cordex-model`, `cordex-http`, `cordex-interactions` (`verify`), and `cordex` (`default-features = false, features = ["http", "interactions-verify"]`) compile cleanly to `wasm32-unknown-unknown` with zero Tokio runtime or native TLS dependencies:

```toml
[dependencies]
cordex = { version = "0.3.2", default-features = false, features = ["http", "interactions-verify"] }
serde_json = "1"
worker = "0.5"
```

### Handling interactions in a Worker

Use `verify_and_parse` to verify the Ed25519 signature, check timestamp freshness against `worker::Date::now()`, and handle `PING` → `PONG`:

```rust,ignore
use cordex::interactions::verify::{
    PublicKey, SIGNATURE_HEADER, TIMESTAMP_HEADER, VerifiedPayload, verify_and_parse,
};
use cordex::model::interaction::{InteractionData, InteractionResponse};
use worker::*;

#[event(fetch)]
async fn fetch(mut req: Request, env: Env, _ctx: Context) -> Result<Response> {
    if req.method() != Method::Post {
        return Response::error("POST only", 405);
    }
    let Some(sig) = req.headers().get(SIGNATURE_HEADER)? else {
        return Response::error("missing signature", 401);
    };
    let Some(ts) = req.headers().get(TIMESTAMP_HEADER)? else {
        return Response::error("missing timestamp", 401);
    };
    let body = req.bytes().await?;
    let key = PublicKey::from_hex(&env.secret("DISCORD_PUBLIC_KEY")?.to_string())
        .map_err(|e| worker::Error::RustError(e.to_string()))?;

    let now_secs = Date::now().as_millis() / 1000;
    let payload = match verify_and_parse(&key, &sig, &ts, &body, Some(now_secs), None) {
        Ok(p) => p,
        Err(_) => return Response::error("invalid signature", 401),
    };

    let response = match payload {
        VerifiedPayload::Ping(pong) => *pong,
        VerifiedPayload::Interaction(interaction) => match &interaction.data {
            Some(InteractionData::Command(cmd)) if cmd.name.as_ref() == "ping" => {
                InteractionResponse::message("Pong from Cloudflare Workers!")
            }
            _ => InteractionResponse::message("Unknown command"),
        },
    };

    Response::from_json(&response)
}
```

### Deferred responses & REST follow-ups in Workers

For commands that take longer than 3 seconds (e.g. calling external APIs or D1/KV), return `InteractionResponse::defer(false)` (or `defer(true)` for ephemeral) immediately and run the work inside `ctx.wait_until(...)` using `InteractionHandle::from_deferred(client, &interaction)` with a custom `cordex::http::Transport` backed by `worker::Fetch`:

```rust,ignore
use std::sync::Arc;
use cordex::http::{Client, HttpError, RawResponse, Transport, TransportFuture};
use cordex::interactions::InteractionHandle;
use worker::{Fetch, Headers, Method, Request as WorkerRequest, RequestInit};

struct WorkerFetchTransport;

impl Transport for WorkerFetchTransport {
    fn send(&self, req: http::Request<bytes::Bytes>) -> TransportFuture<'_> {
        Box::pin(async move {
            let mut headers = Headers::new();
            for (k, v) in req.headers() {
                if let Ok(val) = v.to_str() {
                    let _ = headers.append(k.as_str(), val);
                }
            }
            let mut init = RequestInit::new();
            init.with_method(Method::from(req.method().as_str().to_owned()));
            init.with_headers(headers);
            if !req.body().is_empty() {
                init.with_body(Some(req.body().as_ref().into()));
            }
            let worker_req = WorkerRequest::new_with_init(&req.uri().to_string(), &init)
                .map_err(HttpError::transport)?;
            let mut resp = Fetch::Request(worker_req)
                .send()
                .await
                .map_err(HttpError::transport)?;

            let status = http::StatusCode::from_u16(resp.status_code())
                .unwrap_or(http::StatusCode::INTERNAL_SERVER_ERROR);
            let mut out_headers = http::HeaderMap::new();
            for (k, v) in resp.headers().entries() {
                if let (Ok(name), Ok(val)) = (
                    http::header::HeaderName::from_bytes(k.as_bytes()),
                    http::header::HeaderValue::from_str(&v),
                ) {
                    out_headers.append(name, val);
                }
            }
            let body = resp.bytes().await.map_err(HttpError::transport)?;
            Ok(RawResponse {
                status,
                headers: out_headers,
                body: bytes::Bytes::from(body),
            })
        })
    }
}

// Inside your fetch handler:
// let client = Client::builder(token)
//     .custom_transport(Arc::new(WorkerFetchTransport))
//     .build()?;
// let handle = InteractionHandle::from_deferred(client, &interaction);
// ctx.wait_until(async move {
//     let _ = handle.respond("Finished heavy work!").await;
// });
// Response::from_json(&InteractionResponse::defer(false))
```
