mod chat;
mod host_key;
mod input;
mod launcher;
mod launcher_settings;
mod launcher_view;
mod local_terminal;
mod ui;

use std::{
    collections::HashMap, env, error::Error, fs, io, io::IsTerminal, net::SocketAddr, path::Path,
    sync::Arc,
};

use russh::{
    Channel, ChannelId, ChannelMsg, Pty, Sig,
    keys::{HashAlg, PublicKey},
    server::{self, Auth, Handler, Msg, Server, Session},
};
use tokio::{net::TcpListener, task::JoinHandle};

use chat::{Chat, SendError};
use input::{Input, Key};
use ui::ChatView;

const ENTER_SCREEN: &[u8] = b"\x1b[?1049h\x1b[?25l";
const LEAVE_SCREEN: &[u8] = b"\x1b[0m\x1b[?25h\x1b[?1049l";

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
    pending_channels: HashMap<ChannelId, PendingChannel>,
    shells: HashMap<ChannelId, ChatShell>,
}

struct PendingChannel {
    channel: Channel<Msg>,
    size: Option<(u32, u32)>,
}

struct ChatShell(JoinHandle<Result<(), russh::Error>>);

impl Drop for ChatShell {
    fn drop(&mut self) {
        self.0.abort();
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
        self.pending_channels.insert(
            channel.id(),
            PendingChannel {
                channel,
                size: None,
            },
        );
        Ok(true)
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        cols: u32,
        rows: u32,
        _pixel_width: u32,
        _pixel_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(pending) = self.pending_channels.get_mut(&channel) else {
            return session.channel_failure(channel);
        };
        pending.size = Some((cols, rows));
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let (Some(username), Some(pending)) = (&self.username, self.pending_channels.remove(&id))
        else {
            return session.channel_failure(id);
        };
        let Some(size) = pending.size else {
            session.channel_failure(id)?;
            return session.close(id);
        };

        session.channel_success(id)?;
        self.shells.insert(
            id,
            ChatShell(tokio::spawn(run_shell(
                pending.channel,
                self.chat.clone(),
                username.clone(),
                size,
            ))),
        );
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.pending_channels.remove(&channel).is_some() {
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

async fn run_shell(
    mut channel: Channel<Msg>,
    chat: Arc<Chat>,
    username: String,
    (cols, rows): (u32, u32),
) -> Result<(), russh::Error> {
    let (partner, history, mut messages) = chat.join(&username);
    let mut view = ChatView::new(username.clone(), partner, history);
    let mut input = Input::default();
    view.resize(cols, rows);
    let mut first_frame = ENTER_SCREEN.to_vec();
    first_frame.extend(view.render());
    channel.data(first_frame.as_slice()).await?;

    let missed_messages = 'chat: loop {
        tokio::select! {
            event = channel.wait() => match event {
                Some(ChannelMsg::Data { data }) => {
                    let mut redraw = false;
                    for key in data.iter().filter_map(|&byte| input.key(byte)) {
                        match key {
                            Key::Quit => break 'chat false,
                            Key::Edit(edit) => view.edit(edit),
                            Key::Send if view.draft().trim().is_empty() => continue,
                            Key::Send => {
                                send_draft(&chat, &username, &mut view).await;
                                // fixed: a pasted batch can fill the sender's inbox with its own messages.
                                while let Ok(message) = messages.try_recv() {
                                    view.receive(message);
                                }
                            }
                        }
                        redraw = true;
                    }
                    if !redraw {
                        continue;
                    }
                }
                Some(ChannelMsg::WindowChange { col_width, row_height, .. }) => {
                    view.resize(col_width, row_height);
                }
                Some(ChannelMsg::Eof | ChannelMsg::Signal { signal: Sig::INT | Sig::TERM }) => {
                    break 'chat false;
                }
                Some(ChannelMsg::Close) | None => return Ok(()),
                _ => continue,
            },
            message = messages.recv() => match message {
                Some(message) => view.receive(message),
                None => break 'chat true,
            },
        }
        let frame = view.render();
        if !frame.is_empty() {
            channel.data(frame.as_slice()).await?;
        }
    };

    channel.data(LEAVE_SCREEN).await?;
    if missed_messages {
        channel
            .data(&b"Whisper fell behind. Reconnect to load recent messages.\r\n"[..])
            .await?;
    }
    channel.exit_status(u32::from(missed_messages)).await?;
    channel.eof().await?;
    channel.close().await
}

async fn send_draft(chat: &Arc<Chat>, username: &str, view: &mut ChatView) {
    let chat = chat.clone();
    let username = username.to_owned();
    let draft = view.draft().to_owned();
    // fixed: saving to disk must not block the SSH runtime.
    match tokio::task::spawn_blocking(move || chat.send(&username, draft)).await {
        Ok(Ok(())) => view.sent(),
        Ok(Err(SendError::NoPartner)) => view.notice("Your account has no conversation partner."),
        Ok(Err(SendError::InvalidMessage)) => view.notice("The message is empty or too long."),
        Ok(Err(SendError::Storage(error))) => {
            eprintln!("Could not save a message: {error}");
            view.notice("Could not save the message. Your draft is still here.");
        }
        Err(error) => {
            eprintln!("Could not finish saving a message: {error}");
            view.notice("Could not save the message. Your draft is still here.");
        }
    }
}

struct PreparedServer {
    server: WhisperServer,
    config: Arc<server::Config>,
    listener: TcpListener,
    fingerprint: String,
}

async fn prepare_server(directory: &Path, address: &str) -> Result<PreparedServer, Box<dyn Error>> {
    let listener = TcpListener::bind(address)
        .await
        .map_err(|error| format!("Could not listen on {address}: {error}"))?;
    let accounts_path = directory.join("accounts");
    let accounts = fs::read_to_string(&accounts_path)
        .map_err(|error| format!("Could not read {}: {error}", accounts_path.display()))?;
    let history_path = directory.join("messages");
    let chat = Arc::new(
        Chat::open(&accounts, &history_path)
            .map_err(|error| format!("Could not open chat history: {error}"))?,
    );
    let key_path = directory.join("host_key");
    let key = host_key::load_or_create(&key_path)
        .map_err(|error| format!("Could not load or create {}: {error}", key_path.display()))?;
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
    let config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });

    Ok(PreparedServer {
        server: WhisperServer { chat },
        config,
        listener,
        fingerprint,
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [arg] if arg == "--help" || arg == "-h" => {
            println!(
                "whisper [menu | serve]\n\n  menu   Open the host and join menu\n  serve  Start a server using .whisper/accounts and WHISPER_LISTEN"
            );
            return Ok(());
        }
        [arg] if arg == "menu" => return launcher::run().await,
        [arg] if arg == "serve" => {}
        [] if env::var_os("WHISPER_LISTEN").is_none()
            && io::stdin().is_terminal()
            && io::stdout().is_terminal() =>
        {
            return launcher::run().await;
        }
        [] => {}
        _ => return Err("Usage: whisper [menu | serve]".into()),
    }

    let address = env::var("WHISPER_LISTEN").unwrap_or_else(|_| "127.0.0.1:2222".into());
    let mut instance = prepare_server(Path::new(".whisper"), &address).await?;
    println!(
        "Whisper is listening on {}",
        instance.listener.local_addr()?
    );
    println!("SSH host fingerprint: {}", instance.fingerprint);
    instance
        .server
        .run_on_socket(instance.config, &instance.listener)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::{
        client,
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
        shell
            .request_pty(true, "xterm-256color", 80, 24, 0, 0, &[])
            .await
            .unwrap();
        assert!(matches!(shell.wait().await, Some(ChannelMsg::Success)));
        shell.request_shell(true).await.unwrap();
        assert!(matches!(shell.wait().await, Some(ChannelMsg::Success)));
        (client, shell)
    }

    async fn read_frame(shell: &mut Channel<client::Msg>, text: &str) -> String {
        let mut output = Vec::new();
        let found = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(event) = shell.wait().await {
                if let ChannelMsg::Data { data } = event {
                    output.extend(data.iter());
                    let terminal = String::from_utf8_lossy(&output);
                    let found = if text.starts_with('\x1b') {
                        terminal.contains(text)
                    } else {
                        screen_text(&terminal).contains(text)
                    };
                    if found {
                        return true;
                    }
                }
            }
            false
        })
        .await;
        assert!(
            matches!(found, Ok(true)),
            "Waiting for {text:?}, received {:?}",
            String::from_utf8_lossy(&output)
        );
        String::from_utf8(output).unwrap()
    }

    fn screen_text(output: &str) -> String {
        let mut screen = [[' '; 80]; 24];
        let (mut row, mut col) = (0, 0);
        let mut characters = output.chars();
        while let Some(character) = characters.next() {
            if character == '\x1b' && characters.next() == Some('[') {
                let mut parameters = String::new();
                for character in characters.by_ref() {
                    if ('@'..='~').contains(&character) {
                        if character == 'H'
                            && let Some((y, x)) = parameters.split_once(';')
                        {
                            row = y.parse::<usize>().unwrap() - 1;
                            col = x.parse::<usize>().unwrap() - 1;
                        }
                        if character == 'J' && parameters == "2" {
                            screen = [[' '; 80]; 24];
                        }
                        break;
                    }
                    parameters.push(character);
                }
            } else if row < 24 && col < 80 {
                screen[row][col] = character;
                col += 1;
            }
        }
        screen
            .iter()
            .map(|line| line.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    async fn quit(shell: &mut Channel<client::Msg>) {
        shell.data(&b"\x03"[..]).await.unwrap();
        read_frame(shell, std::str::from_utf8(LEAVE_SCREEN).unwrap()).await;
        while let Some(event) = shell.wait().await {
            if let ChannelMsg::ExitStatus { exit_status } = event {
                assert_eq!(exit_status, 0);
                return;
            }
        }
        panic!("Chat closed without an exit status");
    }

    fn test_key() -> Arc<PrivateKey> {
        Arc::new(PrivateKey::random(&mut rand::thread_rng(), Algorithm::Ed25519).unwrap())
    }

    async fn start_server(
        accounts: &str,
        path: &Path,
        key: Arc<PrivateKey>,
    ) -> (SocketAddr, JoinHandle<std::io::Result<()>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let chat = Arc::new(Chat::open(accounts, path).unwrap());
        let config = Arc::new(server::Config {
            keys: vec![(*key).clone()],
            auth_rejection_time: Duration::ZERO,
            ..Default::default()
        });
        let server = tokio::spawn(async move {
            WhisperServer { chat }
                .run_on_socket(config, &listener)
                .await
        });
        (address, server)
    }

    #[tokio::test]
    async fn ssh_chat_preserves_draft_privacy_and_offline_history() {
        let path = env::temp_dir().join(format!("whisper-history-{:016x}", rand::random::<u64>()));
        let result = run_chat_test(&path).await;
        fs::remove_file(path).unwrap();
        result.expect("SSH chat timed out");
    }

    async fn run_chat_test(path: &Path) -> Result<(), tokio::time::error::Elapsed> {
        tokio::time::timeout(Duration::from_secs(10), async {
            let alice_key = test_key();
            let bob_key = test_key();
            let charlie_key = test_key();
            let host_key = test_key();
            let accounts = format!(
                "alice bob {}\nbob alice {}\ncharlie - {}\n",
                alice_key.public_key().to_openssh().unwrap(),
                bob_key.public_key().to_openssh().unwrap(),
                charlie_key.public_key().to_openssh().unwrap(),
            );
            let (address, server) = start_server(&accounts, path, host_key.clone()).await;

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

            let (alice_client, mut alice) = join_chat(address, "alice", alice_key).await;
            let (charlie_client, mut charlie) =
                join_chat(address, "charlie", charlie_key.clone()).await;
            read_frame(&mut alice, "Chat with bob").await;
            read_frame(&mut charlie, "no conversation partner").await;
            alice.data(&b"before Bob joins\r"[..]).await.unwrap();
            read_frame(&mut alice, "before Bob joins").await;

            let (bob_client, mut bob) = join_chat(address, "bob", bob_key.clone()).await;
            let (other_bob_client, mut other_bob) =
                join_chat(address, "bob", bob_key.clone()).await;
            read_frame(&mut bob, "before Bob joins").await;
            read_frame(&mut other_bob, "before Bob joins").await;

            alice.data(&b"hello Bbo\x1b["[..]).await.unwrap();
            read_frame(&mut alice, "hello Bbo").await;
            alice.data(&b"D\x7f"[..]).await.unwrap();
            bob.data(&b"hi Alice\r\n"[..]).await.unwrap();
            read_frame(&mut alice, "hi Alice").await;

            alice.window_change(50, 16, 0, 0).await.unwrap();
            let resized = read_frame(&mut alice, "hello Bo").await;
            assert!(resized.contains("\x1b[2J"));
            alice.data(&b"\x1b[Fb\r"[..]).await.unwrap();
            read_frame(&mut bob, "hello Bob").await;
            read_frame(&mut other_bob, "hello Bob").await;

            assert!(
                tokio::time::timeout(Duration::from_millis(150), charlie.wait())
                    .await
                    .is_err()
            );
            charlie.data(&b"keep this draft\r"[..]).await.unwrap();
            read_frame(&mut charlie, "Your account has no conversation partner.").await;
            charlie.window_change(70, 18, 0, 0).await.unwrap();
            read_frame(&mut charlie, "keep this draft").await;

            quit(&mut bob).await;
            quit(&mut other_bob).await;
            alice.data(&b"after Bob leaves\r"[..]).await.unwrap();
            read_frame(&mut alice, "after Bob leaves").await;
            quit(&mut alice).await;
            quit(&mut charlie).await;
            drop((alice, bob, other_bob, charlie));
            drop((
                alice_client,
                bob_client,
                other_bob_client,
                charlie_client,
                rejected,
            ));
            server.abort();
            let _ = server.await;

            // Wait for the sessions from the first server to release the history file.
            let (address, restarted) = loop {
                match Chat::open(&accounts, path) {
                    Ok(chat) => {
                        drop(chat);
                        break start_server(&accounts, path, host_key).await;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    Err(error) => panic!("Could not reopen history: {error}"),
                }
            };
            let (_bob, mut bob) = join_chat(address, "bob", bob_key.clone()).await;
            let history = screen_text(&read_frame(&mut bob, "after Bob leaves").await);
            assert_eq!(history.matches("after Bob leaves").count(), 1);
            assert!(history.find("before Bob joins").unwrap() < history.find("hi Alice").unwrap());
            assert!(history.find("hi Alice").unwrap() < history.find("hello Bob").unwrap());
            assert!(history.find("hello Bob").unwrap() < history.find("after Bob leaves").unwrap());
            let (_charlie, mut charlie) = join_chat(address, "charlie", charlie_key).await;
            let frame = screen_text(&read_frame(&mut charlie, "no conversation partner").await);
            assert!(!frame.contains("after Bob leaves"));
            assert!(!frame.contains("before Bob joins"));
            quit(&mut bob).await;
            quit(&mut charlie).await;
            restarted.abort();
            let _ = restarted.await;
        })
        .await
    }
}
