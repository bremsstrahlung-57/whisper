use std::{error::Error, net::SocketAddr, sync::Arc};

use russh::{
    Channel, ChannelId,
    keys::{Algorithm, PrivateKey},
    server::{self, Auth, Handler, Msg, Server, Session},
};
use tokio::net::TcpListener;

struct WhisperServer;

impl server::Server for WhisperServer {
    type Handler = WhisperHandler;

    fn new_client(&mut self, _peer: Option<SocketAddr>) -> Self::Handler {
        WhisperHandler
    }
}

struct WhisperHandler;

impl Handler for WhisperHandler {
    type Error = russh::Error;

    async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        session.data(channel, "Hello from Whisper!\r\n".as_bytes().into())?;
        Ok(())
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let config = Arc::new(server::Config {
        keys: vec![PrivateKey::random(
            &mut rand::thread_rng(),
            Algorithm::Ed25519,
        )?],
        ..Default::default()
    });

    let listener = TcpListener::bind("127.0.0.1:2222").await?;
    println!("starting ssh server on 127.0.0.1:2222");

    WhisperServer.run_on_socket(config, &listener).await?;
    Ok(())
}
