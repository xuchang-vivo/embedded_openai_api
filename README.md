# embedded_openai_api

`embedded_openai_api` is a `no_std` OpenAI-compatible API client. It owns API
paths, authentication headers, JSON models, error decoding, and SSE parsing,
as well as HTTP/1.1 request construction and response framing. It deliberately
does not own TCP, DNS, TLS, or an async executor.

```text
application / agent loop
          |
          v
embedded_openai_api (OpenAI JSON + HTTP/1.1 + SSE)
          |
          v
SocketTransport + embedded_io::Read/Write
          |
          +-- embedded TCP + embedded-tls
          +-- Wi-Fi/modem AT-command transport
          +-- RTOS network service / IPC proxy
          +-- host TCP + rustls transport
```

The crate requires an allocator because OpenAI JSON payloads and model output
are dynamically sized, but it does not require `std`.

## Cargo dependency

```toml
[dependencies]
embedded_openai_api = { path = "path/to/embedded_openai_api", default-features = false }
```

The library uses the `alloc` configurations of `serde` and `serde_json`, the
blocking traits from `embedded-io`, and no_std `httparse`. Enable the `std`
feature only when host-side `Error` and I/O integrations are useful.

## Transport boundary

Implement `SocketTransport` for the platform's blocking socket provider. The
returned socket must implement `embedded_io::Read + Write`:

```rust,ignore
impl SocketTransport for MyTransport {
    type Error = MyNetworkError;
    type Socket<'a> = MySocket<'a>;

    fn connect<'a>(
        &'a mut self,
        host: &str,
        port: u16,
        scheme: Scheme,
    ) -> Result<Self::Socket<'a>, Self::Error> {
        // Resolve and connect using the platform TCP implementation. For
        // Scheme::Https, return a stream wrapped by embedded-tls.
    }
}
```

The library writes the request line, Host, Content-Length and other headers,
then parses the status line and response headers. Response bodies support
Content-Length, chunked transfer encoding (including trailers), and reading
until connection close. No `async fn`, Future, waker, or executor is involved.

The HTTP codec is informed by the same embedded HTTP concerns addressed by
`reqwless`, but is implemented here against blocking `embedded-io` traits so
the API remains usable on systems without an async runtime.

## Typed request

```rust,ignore
use embedded_openai_api::{
    api::responses::CreateResponseRequest,
    Client,
};

let mut client = Client::new(my_transport, api_key)?;
let request = CreateResponseRequest::new("gpt-5.4", "Say hello in five words.");
let response = client.create_response(&request)?;
let text = response.data.output_text();
```

Typed modules currently cover:

- Responses, including token counting and SSE event models
- Chat Completions, including chunks and tool-call fields
- Embeddings, including float and base64 encodings
- Model listing and retrieval

`get_json`, `post_json`, `delete_json`, `send_raw`, and `post_json_stream` are
public so OpenAI-compatible endpoints can be used before a dedicated typed
wrapper is added.

## Streaming

Responses and Chat Completions return `ApiStream`. It consumes the transport's
body incrementally and handles fragmented CRLF or LF SSE records:

```rust,ignore
use embedded_openai_api::{api::responses::ResponseStreamEvent, SseJson};

let mut stream = client.create_response_stream(&request)?;
while let Some(item) = stream.next_json::<ResponseStreamEvent>()? {
    match item {
        SseJson::Data { data, .. } => { /* handle data.kind / data.delta */ }
        SseJson::Done => break,
    }
}
```

## Host agent loop

The standalone host example proves the raw socket boundary with blocking TCP
and rustls. It maintains message history for continuous conversation and has
no async executor dependency:

```bash
cd examples/host_agent_loop
OPENAI_API_KEY=... cargo run
```

Optional variables are `OPENAI_API_BASE` (defaults to
`https://api.deepseek.com`) and `OPENAI_MODEL` (defaults to `deepseek-chat`).
For a non-interactive smoke test:

```bash
OPENAI_API_KEY=... cargo run -- --once "Reply with exactly: transport works"
```

The current client opens one socket for each request and sends
`Connection: close`. Connection pooling can be added later without changing
the OpenAI models or the socket trait.

### embedded-tls compatibility

`embedded-tls` provides a blocking `TlsConnection` that can implement the
`SocketTransport` HTTPS branch without an executor. For the current workspace
toolchain and DeepSeek endpoint, however:

- `embedded-tls 0.17` compiles but fails while decoding the server's TLS 1.3
  `EncryptedExtensions/SupportedGroups` response.
- `embedded-tls 0.18` contains newer protocol handling, but its crates.io
  package requires edition-2024 Cargo support that this Rust 1.84-dev
  toolchain does not provide.

The host example therefore keeps blocking rustls with certificate validation.
Do not use `UnsecureProvider` with an API key as a workaround. Re-test the
blocking embedded-tls adapter after upgrading the workspace toolchain.
