use std::{convert::Infallible, fmt::Write as _};

use embedded_io::{ErrorType, Read, Write};
use embedded_openai_api::{
    api::{
        chat::{ChatCompletionRequest, ChatMessage},
        responses::{CreateResponseRequest, ResponseObject},
    },
    BufferedBody, Client, Error, Scheme, SocketTransport, SseJson, SseStream,
};

struct MockTransport {
    response: Vec<u8>,
    request: Vec<u8>,
    read_chunk_size: usize,
    connected_host: Option<String>,
    connected_port: Option<u16>,
    connected_scheme: Option<Scheme>,
}

impl MockTransport {
    fn with_response(response: Vec<u8>) -> Self {
        Self {
            response,
            request: Vec::new(),
            read_chunk_size: 7,
            connected_host: None,
            connected_port: None,
            connected_scheme: None,
        }
    }

    fn json(status: u16, reason: &str, body: &str) -> Self {
        let mut response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nx-request-id: req_test\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body.as_bytes());
        Self::with_response(response)
    }
}

struct MockSocket<'a> {
    response: &'a [u8],
    request: &'a mut Vec<u8>,
    offset: usize,
    read_chunk_size: usize,
}

impl ErrorType for MockSocket<'_> {
    type Error = Infallible;
}

impl Read for MockSocket<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize, Self::Error> {
        if self.offset == self.response.len() || buffer.is_empty() {
            return Ok(0);
        }
        let count = (self.response.len() - self.offset)
            .min(buffer.len())
            .min(self.read_chunk_size);
        buffer[..count].copy_from_slice(&self.response[self.offset..self.offset + count]);
        self.offset += count;
        Ok(count)
    }
}

impl Write for MockSocket<'_> {
    fn write(&mut self, buffer: &[u8]) -> Result<usize, Self::Error> {
        self.request.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl SocketTransport for MockTransport {
    type Error = Infallible;
    type Socket<'a> = MockSocket<'a>;

    fn connect<'a>(
        &'a mut self,
        host: &str,
        port: u16,
        scheme: Scheme,
    ) -> Result<Self::Socket<'a>, Self::Error> {
        self.connected_host = Some(host.to_owned());
        self.connected_port = Some(port);
        self.connected_scheme = Some(scheme);
        Ok(MockSocket {
            response: &self.response,
            request: &mut self.request,
            offset: 0,
            read_chunk_size: self.read_chunk_size,
        })
    }
}

#[test]
fn builds_http_request_at_socket_boundary_and_decodes_response() {
    let transport = MockTransport::json(
        200,
        "OK",
        r#"{
            "id":"chatcmpl_test","object":"chat.completion","created":1,"model":"test-model",
            "choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
        }"#,
    );
    let mut client = Client::builder(transport)
        .with_endpoint("https://example.test:8443/v1/")
        .with_api_key("secret")
        .with_organization("org_test")
        .with_project("proj_test")
        .build()
        .unwrap();
    let request = ChatCompletionRequest::new("test-model", vec![ChatMessage::user("hi")]);

    let response = client.chat_completion(&request).unwrap();
    assert_eq!(
        response.data.choices[0].message.content.as_deref(),
        Some("hello")
    );
    assert_eq!(response.header("X-Request-Id"), Some("req_test"));

    let transport = client.into_transport();
    assert_eq!(transport.connected_host.as_deref(), Some("example.test"));
    assert_eq!(transport.connected_port, Some(8443));
    assert_eq!(transport.connected_scheme, Some(Scheme::Https));
    let request = std::str::from_utf8(&transport.request).unwrap();
    assert!(request.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
    assert!(request.contains("Host: example.test:8443\r\n"));
    assert!(request.contains("Connection: close\r\n"));
    assert!(request.contains("Authorization: Bearer secret\r\n"));
    assert!(request.contains("OpenAI-Organization: org_test\r\n"));
    assert!(request.contains("OpenAI-Project: proj_test\r\n"));
    assert!(request.contains("Content-Type: application/json\r\n"));
    assert!(request.contains("Content-Length: "));
    let body = request.split_once("\r\n\r\n").unwrap().1;
    let json: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(json["messages"][0]["role"], "user");
    assert_eq!(json["messages"][0]["content"], "hi");
    assert!(json.get("stream").is_none());
}

#[test]
fn parses_openai_error_envelope() {
    let transport = MockTransport::json(
        429,
        "Too Many Requests",
        r#"{"error":{"message":"rate limited","type":"rate_limit_error","param":null,"code":"rate_limit"}}"#,
    );
    let mut client = Client::new(transport, "secret").unwrap();
    let request = ChatCompletionRequest::new("test-model", vec![ChatMessage::user("hi")]);

    let error = client.chat_completion(&request).unwrap_err();
    match error {
        Error::Api {
            status,
            error: Some(error),
            ..
        } => {
            assert_eq!(status, 429);
            assert_eq!(error.message, "rate limited");
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn enforces_buffered_response_limit() {
    let transport = MockTransport::json(200, "OK", r#"{"object":"list","data":[]}"#);
    let mut client = Client::builder(transport)
        .with_max_response_body_size(4)
        .build()
        .unwrap();

    let error = client.list_models().unwrap_err();
    assert!(matches!(error, Error::ResponseTooLarge { limit: 4 }));
}

#[test]
fn decodes_chunked_http_body_and_fragmented_sse() {
    let sse = "event: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\r\n\r\ndata: [DONE]\n\n";
    let mut raw =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nx-request-id: req_stream\r\n\r\n"
            .to_vec();
    for chunk in sse.as_bytes().chunks(5) {
        write!(&mut raw_string(&mut raw), "{:X}\r\n", chunk.len()).unwrap();
        raw.extend_from_slice(chunk);
        raw.extend_from_slice(b"\r\n");
    }
    raw.extend_from_slice(b"0\r\nx-trailer: done\r\n\r\n");

    let transport = MockTransport::with_response(raw);
    let mut client = Client::new(transport, "secret").unwrap();
    let request = CreateResponseRequest::new("test-model", "hello");

    let mut stream = client.create_response_stream(&request).unwrap();
    let first = stream.next_json::<serde_json::Value>().unwrap();
    match first {
        Some(SseJson::Data { event, data }) => {
            assert_eq!(event.as_deref(), Some("response.output_text.delta"));
            assert_eq!(data["delta"], "hi");
        }
        other => panic!("unexpected SSE item: {other:?}"),
    }
    assert!(matches!(
        stream.next_json::<serde_json::Value>().unwrap(),
        Some(SseJson::Done)
    ));
    assert!(stream.next_event().unwrap().is_none());
    drop(stream);

    let transport = client.into_transport();
    let request = std::str::from_utf8(&transport.request).unwrap();
    assert!(request.contains("Accept: text/event-stream\r\n"));
    let json: serde_json::Value =
        serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(json["stream"], true);
}

#[test]
fn reads_connection_delimited_body() {
    let body = r#"{"object":"list","data":[]}"#;
    let mut raw = b"HTTP/1.1 200 OK\r\nx-mode: close\r\n\r\n".to_vec();
    raw.extend_from_slice(body.as_bytes());
    let mut client = Client::builder(MockTransport::with_response(raw))
        .with_endpoint("http://127.0.0.1:8080/api")
        .build()
        .unwrap();

    let response = client.list_models().unwrap();
    assert!(response.data.data.is_empty());
    let transport = client.into_transport();
    assert_eq!(transport.connected_scheme, Some(Scheme::Http));
    assert_eq!(transport.connected_port, Some(8080));
}

#[test]
fn response_output_text_joins_text_parts() {
    let response: ResponseObject = serde_json::from_str(
        r#"{
            "id":"resp_test","object":"response","output":[{
                "type":"message","content":[
                    {"type":"output_text","text":"hello "},
                    {"type":"output_text","text":"world"}
                ]
            }]
        }"#,
    )
    .unwrap();
    assert_eq!(response.output_text(), "hello world");
}

#[test]
fn sse_event_limit_is_enforced() {
    let body = BufferedBody::new(b"data: 123456\n\n".to_vec());
    let mut stream = SseStream::new(body).with_max_event_size(4);
    assert!(matches!(
        stream.next_event(),
        Err(embedded_openai_api::StreamError::EventTooLarge { limit: 4 })
    ));
}

struct VecFormatter<'a>(&'a mut Vec<u8>);

impl std::fmt::Write for VecFormatter<'_> {
    fn write_str(&mut self, value: &str) -> std::fmt::Result {
        self.0.extend_from_slice(value.as_bytes());
        Ok(())
    }
}

fn raw_string(bytes: &mut Vec<u8>) -> VecFormatter<'_> {
    VecFormatter(bytes)
}
