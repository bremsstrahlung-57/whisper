mod chat;
mod host_key;

use std::{collections::HashMap, error::Error, fs, net::SocketAddr, path::Path, sync::Arc};

use russh::{
    Channel, ChannelId, ChannelWriteHalf,
    keys::PublicKey,
    server::{self, Auth, Handler, Msg, Server, Session},
};
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle};

use chat::{Chat, Message, SendError};

struct WhisperServer {
    chat: Arc<Chat>,
}

impl server::Server for WhisperServer {
    type Handler = WhisperHandler;

    fn new_client(&mut self, _peer: Option<SocketAddr>) -> Self::Handler {
        WhisperHandler {
            username: None,
            chat: self.chat.clone(),
            pending_channels: HashMap::new(),
            shells: HashMap::new(),
        }
    }
}

struct WhisperHandler {
    username: Option<String>,
    chat: Arc<Chat>,
    pending_channels: HashMap<ChannelId, ChannelWriteHalf<Msg>>,
    shells: HashMap<ChannelId, ChatShell>,
}

struct ChatShell {
    input: Vec<u8>,
    _inbox: mpsc::Sender<Arc<Message>>,
    delivery: JoinHandle<()>,
}

impl Drop for ChatShell {
    fn drop(&mut self) {
        self.delivery.abort();
    }
}

impl Handler for WhisperHandler {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        key: &PublicKey,
    ) -> Result<Auth, Self::Error> {
        Ok(if self.chat.accepts_key(user, key) {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_publickey(&mut self, user: &str, key: &PublicKey) -> Result<Auth, Self::Error> {
        if self.chat.accepts_key(user, key) {
            self.username = Some(user.to_owned());
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        if self.username.is_none() {
            return Ok(false);
        }
        let (_, output) = channel.split();
        self.pending_channels.insert(output.id(), output);
        Ok(true)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let (Some(username), Some(output)) =
            (&self.username, self.pending_channels.remove(&channel))
        else {
            return session.channel_failure(channel);
        };

        let (inbox, mut messages) = self.chat.join(username);
        session.channel_success(channel)?;
        let delivery = tokio::spawn(async move {
            let welcome = "Hello from Whisper!\r\nType a message and press Enter to send it.\r\n";
            if output.data(welcome.as_bytes()).await.is_err() {
                return;
            }
            while let Some(message) = messages.recv().await {
                let text = format!("{}: {}\r\n", message.sender, message.body);
                if output.data(text.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        self.shells.insert(
            channel,
            ChatShell {
                input: Vec::new(),
                _inbox: inbox,
                delivery,
            },
        );
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let (Some(username), Some(shell)) = (&self.username, self.shells.get_mut(&channel)) else {
            return Ok(());
        };

        for part in data.split_inclusive(|byte| *byte == b'\n') {
            shell.input.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                continue;
            }

            let text = String::from_utf8_lossy(&shell.input).replace(char::is_control, "");
            shell.input.clear();
            if !text.trim().is_empty() {
                let notice = match self.chat.send(username, text) {
                    Ok(()) => continue,
                    Err(SendError::NoPartner) => "Your account has no conversation partner.\r\n",
                    Err(SendError::Offline) => {
                        "Your conversation partner is offline. Message was not sent.\r\n"
                    }
                    Err(SendError::Busy) => {
                        "Your conversation partner is busy. Message was not sent.\r\n"
                    }
                };
                session.data(channel, notice.as_bytes().into())?;
            }
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.shells.remove(&channel).is_some() {
            session.exit_status_request(channel, 0)?;
            session.eof(channel)?;
            session.close(channel)?;
        }
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.pending_channels.remove(&channel);
        self.shells.remove(&channel);
        Ok(())
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let directory = Path::new(".whisper");
    let accounts_path = directory.join("accounts");
    let accounts = fs::read_to_string(&accounts_path)
        .map_err(|error| format!("Could not read {}: {error}", accounts_path.display()))?;
    let chat = Arc::new(Chat::from_accounts(&accounts)?);
    let key_path = directory.join("host_key");
    let key = host_key::load_or_create(&key_path)
        .map_err(|error| format!("Could not load or create {}: {error}", key_path.display()))?;
    let config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });

    let listener = TcpListener::bind("127.0.0.1:2222").await?;
    println!("starting ssh server on 127.0.0.1:2222");

    WhisperServer { chat }
        .run_on_socket(config, &listener)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::{
        ChannelMsg, client,
        keys::{Algorithm, PrivateKey, PrivateKeyWithHashAlg},
    };
    use std::time::Duration;

    struct TestClient;

    impl client::Handler for TestClient {
        type Error = russh::Error;

        async fn check_server_key(&mut self, _key: &PublicKey) -> Result<bool, Self::Error> {
            Ok(true)
        }
    }

    async fn join_chat(
        address: SocketAddr,
        username: &str,
        key: Arc<PrivateKey>,
    ) -> (client::Handle<TestClient>, Channel<client::Msg>) {
        let mut client = client::connect(Arc::default(), address, TestClient)
            .await
            .unwrap();
        assert!(
            client
                .authenticate_publickey(username, PrivateKeyWithHashAlg::new(key, None))
                .await
                .unwrap()
                .success()
        );
        let mut shell = client.channel_open_session().await.unwrap();
        shell.request_shell(true).await.unwrap();
        assert!(matches!(shell.wait().await, Some(ChannelMsg::Success)));
        assert!(
            read_message(&mut shell)
                .await
                .starts_with("Hello from Whisper!")
        );
        (client, shell)
    }

    async fn read_message(shell: &mut Channel<client::Msg>) -> String {
        match shell.wait().await {
            Some(ChannelMsg::Data { data }) => String::from_utf8(data.to_vec()).unwrap(),
            event => panic!("Expected chat text, received {event:?}"),
        }
    }

    fn test_key() -> Arc<PrivateKey> {
        Arc::new(PrivateKey::random(&mut rand::thread_rng(), Algorithm::Ed25519).unwrap())
    }

    #[tokio::test]
    async fn ssh_shells_exchange_complete_lines_privately() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let alice_key = test_key();
            let bob_key = test_key();
            let charlie_key = test_key();
            let accounts = format!(
                "alice bob {}\nbob alice {}\ncharlie - {}\n",
                alice_key.public_key().to_openssh().unwrap(),
                bob_key.public_key().to_openssh().unwrap(),
                charlie_key.public_key().to_openssh().unwrap(),
            );
            let chat = Arc::new(Chat::from_accounts(&accounts).unwrap());
            let config = Arc::new(server::Config {
                keys: vec![(*test_key()).clone()],
                auth_rejection_time: Duration::ZERO,
                ..Default::default()
            });
            let server = tokio::spawn(async move {
                WhisperServer { chat }
                    .run_on_socket(config, &listener)
                    .await
            });

            let mut rejected = client::connect(Arc::default(), address, TestClient)
                .await
                .unwrap();
            assert!(!rejected.authenticate_none("alice").await.unwrap().success());
            assert!(
                !rejected
                    .authenticate_publickey(
                        "alice",
                        PrivateKeyWithHashAlg::new(bob_key.clone(), None)
                    )
                    .await
                    .unwrap()
                    .success()
            );
            assert!(
                !rejected
                    .authenticate_publickey(
                        "uninvited",
                        PrivateKeyWithHashAlg::new(bob_key.clone(), None)
                    )
                    .await
                    .unwrap()
                    .success()
            );

            let (_alice, mut alice) = join_chat(address, "alice", alice_key).await;
            let (_charlie, mut charlie) = join_chat(address, "charlie", charlie_key).await;
            alice.data(&b"before Bob joins\n"[..]).await.unwrap();
            assert_eq!(
                read_message(&mut alice).await,
                "Your conversation partner is offline. Message was not sent.\r\n"
            );

            let (_bob, mut bob) = join_chat(address, "bob", bob_key.clone()).await;
            let (_other_bob, mut other_bob) = join_chat(address, "bob", bob_key).await;

            alice.data(&b"hello "[..]).await.unwrap();
            bob.data(&b"hi Alice\r\n"[..]).await.unwrap();
            assert_eq!(read_message(&mut alice).await, "bob: hi Alice\r\n");

            alice.data(&b"Bob\n\nsecond line\n"[..]).await.unwrap();
            assert_eq!(read_message(&mut bob).await, "alice: hello Bob\r\n");
            assert_eq!(read_message(&mut bob).await, "alice: second line\r\n");
            assert_eq!(read_message(&mut other_bob).await, "alice: hello Bob\r\n");
            assert_eq!(read_message(&mut other_bob).await, "alice: second line\r\n");

            charlie.data(&b"hello\n"[..]).await.unwrap();
            assert_eq!(
                read_message(&mut charlie).await,
                "Your account has no conversation partner.\r\n"
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(150), charlie.wait())
                    .await
                    .is_err()
            );

            for shell in [&mut bob, &mut other_bob] {
                shell.eof().await.unwrap();
                while let Some(event) = shell.wait().await {
                    if let ChannelMsg::ExitStatus { exit_status } = event {
                        assert_eq!(exit_status, 0);
                        break;
                    }
                }
            }
            alice.data(&b"after Bob leaves\n"[..]).await.unwrap();
            assert_eq!(
                read_message(&mut alice).await,
                "Your conversation partner is offline. Message was not sent.\r\n"
            );

            server.abort();
        })
        .await
        .expect("SSH chat timed out");
    }
}
