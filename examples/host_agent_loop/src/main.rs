use std::{
    env,
    error::Error,
    io::{self, Write as _},
    net::TcpStream,
    sync::Arc,
    time::Duration,
};

use embedded_io::{ErrorType, Read, Write};
use embedded_openai_api::{
    api::chat::{ChatCompletionRequest, ChatMessage},
    Scheme, SocketTransport,
};
use rustls::{ClientConfig, ClientConnection, OwnedTrustAnchor, RootCertStore, StreamOwned};

struct HostSocketTransport {
    tls_config: Arc<ClientConfig>,
    timeout: Duration,
}

impl HostSocketTransport {
    fn new() -> Self {
        let mut roots = RootCertStore::empty();
        roots.add_trust_anchors(webpki_roots::TLS_SERVER_ROOTS.iter().map(|anchor| {
            OwnedTrustAnchor::from_subject_spki_name_constraints(
                anchor.subject,
                anchor.spki,
                anchor.name_constraints,
            )
        }));
        let tls_config = ClientConfig::builder()
            .with_safe_defaults()
            .with_root_certificates(roots)
            .with_no_client_auth();
        Self {
            tls_config: Arc::new(tls_config),
            timeout: Duration::from_secs(60),
        }
    }
}

enum HostSocket {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl ErrorType for HostSocket {
    type Error = io::Error;
}

impl Read for HostSocket {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize, Self::Error> {
        match self {
            Self::Plain(socket) => io::Read::read(socket, buffer),
            Self::Tls(socket) => io::Read::read(socket.as_mut(), buffer),
        }
    }
}

impl Write for HostSocket {
    fn write(&mut self, buffer: &[u8]) -> Result<usize, Self::Error> {
        match self {
            Self::Plain(socket) => io::Write::write(socket, buffer),
            Self::Tls(socket) => io::Write::write(socket.as_mut(), buffer),
        }
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        match self {
            Self::Plain(socket) => io::Write::flush(socket),
            Self::Tls(socket) => io::Write::flush(socket.as_mut()),
        }
    }
}

impl SocketTransport for HostSocketTransport {
    type Error = io::Error;
    type Socket<'a> = HostSocket;

    fn connect<'a>(
        &'a mut self,
        host: &str,
        port: u16,
        scheme: Scheme,
    ) -> Result<Self::Socket<'a>, Self::Error> {
        let socket = TcpStream::connect((host, port))?;
        socket.set_read_timeout(Some(self.timeout))?;
        socket.set_write_timeout(Some(self.timeout))?;
        socket.set_nodelay(true)?;

        match scheme {
            Scheme::Http => Ok(HostSocket::Plain(socket)),
            Scheme::Https => {
                let server_name = rustls::ServerName::try_from(host)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
                let connection = ClientConnection::new(self.tls_config.clone(), server_name)
                    .map_err(|error| io::Error::new(io::ErrorKind::Other, error))?;
                Ok(HostSocket::Tls(Box::new(StreamOwned::new(
                    connection, socket,
                ))))
            }
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let api_key = env::var("OPENAI_API_KEY")?;
    let endpoint =
        env::var("OPENAI_API_BASE").unwrap_or_else(|_| String::from("https://api.deepseek.com"));
    let model = env::var("OPENAI_MODEL").unwrap_or_else(|_| String::from("deepseek-chat"));
    let mut client = embedded_openai_api::Client::builder(HostSocketTransport::new())
        .with_endpoint(endpoint)
        .with_api_key(api_key)
        .with_max_response_body_size(4 * 1024 * 1024)
        .build()?;

    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--once") {
        let prompt = args.get(1).ok_or("--once requires a prompt")?;
        let reply = run_turn(&mut client, &model, &mut Vec::new(), prompt)?;
        println!("{reply}");
        return Ok(());
    }

    let mut messages = Vec::new();
    println!("Model: {model}. Enter /quit to exit.");
    loop {
        print!("you> ");
        std::io::stdout().flush()?;
        let mut input = String::new();
        if std::io::stdin().read_line(&mut input)? == 0 {
            break;
        }
        let input = input.trim();
        if input == "/quit" || input == "/exit" {
            break;
        }
        if input.is_empty() {
            continue;
        }

        match run_turn(&mut client, &model, &mut messages, input) {
            Ok(reply) => println!("assistant> {reply}"),
            Err(error) => eprintln!("request failed: {error}"),
        }
    }
    Ok(())
}

fn run_turn(
    client: &mut embedded_openai_api::Client<HostSocketTransport>,
    model: &str,
    messages: &mut Vec<ChatMessage>,
    prompt: &str,
) -> Result<String, Box<dyn Error>> {
    messages.push(ChatMessage::user(prompt));
    let request = ChatCompletionRequest::new(model, messages.clone());
    let response = match client.chat_completion(&request) {
        Ok(response) => response,
        Err(error) => {
            messages.pop();
            return Err(Box::new(error));
        }
    };
    let reply = response
        .data
        .choices
        .first()
        .and_then(|choice| choice.message.content.clone())
        .ok_or("response did not contain assistant text")?;
    messages.push(ChatMessage::assistant(reply.clone()));
    Ok(reply)
}
