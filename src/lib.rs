#![no_std]

extern crate alloc;

#[cfg(any(feature = "std", test))]
extern crate std;

pub mod api;
pub mod client;
pub mod error;
pub mod http;
pub mod sse;

pub use client::{ApiResponse, Client, ClientBuilder, DEFAULT_API_ENDPOINT};
pub use error::{ApiError, ConfigError, Error};
pub use http::{
    BufferedBody, Header, HttpBody, HttpError, HttpResponseBody, Method, Request, Response, Scheme,
    SocketTransport,
};
pub use sse::{ApiStream, SseEvent, SseJson, SseStream, StreamError};
