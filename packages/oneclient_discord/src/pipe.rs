//! `discord-rich-presence` opens the first pipe it finds on Windows and waits for its answer
//! without a limit, so one that stays silent would hold the worker for good.

use std::io;
use std::time::Duration;

use discord_rich_presence::DiscordIpc;
use discord_rich_presence::error::Error;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::runtime::{Builder, Runtime};
use tokio::time::timeout;

const PIPE_PREFIX: &str = r"\\.\pipe\discord-ipc-";

/// A running Discord answers in well under a second
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

const CLOSE_OPCODE: u8 = 2;

pub(crate) struct PipeClient {
    client_id: String,
    prefix: String,
    answer_timeout: Duration,
    pipe: Option<NamedPipeClient>,
    runtime: Runtime,
}

impl PipeClient {
    pub(crate) fn new(client_id: &str) -> Self {
        Self::with_prefix(client_id, PIPE_PREFIX, ANSWER_TIMEOUT)
    }

    fn with_prefix(client_id: &str, prefix: &str, answer_timeout: Duration) -> Self {
        Self {
            client_id: client_id.to_owned(),
            prefix: prefix.to_owned(),
            answer_timeout,
            pipe: None,
            runtime: Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("failed to start the Discord RPC runtime"),
        }
    }

    fn open(&mut self, index: usize) -> io::Result<()> {
        let _guard = self.runtime.enter();
        self.pipe = Some(ClientOptions::new().open(format!("{}{index}", self.prefix))?);
        Ok(())
    }
}

impl DiscordIpc for PipeClient {
    /// The first pipe that answers, not the first that opens
    fn connect(&mut self) -> Result<(), Error> {
        let mut failure = Error::IPCConnectionFailed;

        for index in 0..10 {
            if self.open(index).is_err() {
                continue;
            }
            match self.send_handshake() {
                Ok(()) => return Ok(()),
                Err(err) => {
                    tracing::debug!("Discord pipe {index} did not work: {err:?}");
                    failure = err;
                }
            }
        }

        self.pipe = None;
        Err(failure)
    }

    fn reconnect(&mut self) -> Result<(), Error> {
        self.connect()
    }

    fn connect_ipc(&mut self) -> Result<(), Error> {
        self.connect()
    }

    fn send_handshake(&mut self) -> Result<(), Error> {
        self.send(json!({ "v": 1, "client_id": self.client_id }), 0)?;

        let (opcode, answer) = self.recv()?;
        if opcode == u32::from(CLOSE_OPCODE) {
            return Err(Error::ReadError(io::Error::other(format!(
                "Discord refused the connection: {answer}"
            ))));
        }
        Ok(())
    }

    fn get_client_id(&self) -> &str {
        &self.client_id
    }

    fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        let pipe = self.pipe.as_mut().ok_or(Error::NotConnected)?;
        self.runtime
            .block_on(async { timeout(self.answer_timeout, pipe.write_all(data)).await? })
            .map_err(Error::WriteError)
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<(), Error> {
        let pipe = self.pipe.as_mut().ok_or(Error::NotConnected)?;
        self.runtime
            .block_on(async { timeout(self.answer_timeout, pipe.read_exact(buffer)).await? })
            .map_err(Error::ReadError)?;
        Ok(())
    }

    fn close(&mut self) -> Result<(), Error> {
        let _ = self.send(json!({}), CLOSE_OPCODE);
        self.pipe = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    use super::*;

    const READY: (u32, &[u8]) = (1, br#"{"cmd":"DISPATCH","evt":"READY"}"#);
    const REFUSED: (u32, &[u8]) = (2, br#"{"code":4000,"message":"Invalid Client ID"}"#);

    /// Stands in for one Discord, `None` accepts and then says nothing
    fn discord(name: String, answer: Option<(u32, &'static [u8])>) -> mpsc::Receiver<String> {
        let (frames, received) = mpsc::channel();
        let (up, ready) = mpsc::channel();

        std::thread::spawn(move || {
            let runtime = Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async {
                let mut pipe = ServerOptions::new().create(name).unwrap();
                up.send(()).unwrap();
                pipe.connect().await.unwrap();

                while let Some(frame) = read_frame(&mut pipe).await {
                    let _ = frames.send(frame);
                    if let Some((opcode, body)) = answer {
                        let mut reply = opcode.to_le_bytes().to_vec();
                        reply.extend((body.len() as u32).to_le_bytes());
                        reply.extend(body);
                        let _ = pipe.write_all(&reply).await;
                    }
                }
            });
        });

        ready.recv().unwrap();
        received
    }

    async fn read_frame(pipe: &mut NamedPipeServer) -> Option<String> {
        let mut header = [0; 8];
        pipe.read_exact(&mut header).await.ok()?;
        let length = u32::from_le_bytes(header[4..].try_into().unwrap());
        let mut body = vec![0; length as usize];
        pipe.read_exact(&mut body).await.ok()?;
        String::from_utf8(body).ok()
    }

    fn client(test: &str) -> PipeClient {
        let prefix = format!(r"\\.\pipe\oneclient-{test}-{}-", std::process::id());
        PipeClient::with_prefix("1", &prefix, Duration::from_millis(300))
    }

    #[test]
    fn a_silent_pipe_is_passed_over_for_the_one_that_answers() {
        let mut client = client("silent");
        let _silent = discord(format!("{}0", client.prefix), None);
        let answering = discord(format!("{}1", client.prefix), Some(READY));

        client.connect().unwrap();
        client.clear_activity().unwrap();

        assert!(answering.recv().unwrap().contains("client_id"));
        assert!(answering.recv().unwrap().contains("SET_ACTIVITY"));
    }

    #[test]
    fn a_pipe_that_never_answers_is_an_error_instead_of_a_wait() {
        let mut client = client("only-silent");
        let _silent = discord(format!("{}0", client.prefix), None);

        assert!(matches!(
            client.connect(),
            Err(Error::ReadError(err)) if err.kind() == io::ErrorKind::TimedOut
        ));
    }

    #[test]
    fn a_refused_handshake_is_not_a_connection() {
        let mut client = client("refused");
        let _refusing = discord(format!("{}0", client.prefix), Some(REFUSED));

        let err = client.connect().unwrap_err();
        assert!(format!("{err:?}").contains("Invalid Client ID"), "{err:?}");
    }

    #[test]
    fn a_restarted_discord_is_noticed_and_connected_to_again() {
        let mut client = client("restart");
        let name = format!("{}0", client.prefix);
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let first = runtime.block_on(async { ServerOptions::new().create(&name).unwrap() });
        client.open(0).unwrap();
        drop(first);
        assert!(client.clear_activity().is_err());

        let _second = discord(name, Some(READY));
        client.reconnect().unwrap();
        client.clear_activity().unwrap();
    }

    #[test]
    fn no_pipe_at_all_is_still_a_failed_connection() {
        assert!(matches!(
            client("none").connect(),
            Err(Error::IPCConnectionFailed)
        ));
    }
}
