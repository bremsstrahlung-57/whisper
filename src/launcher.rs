use std::{
    env,
    error::Error,
    fs,
    io::{self, IsTerminal, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use russh::{
    keys::{PrivateKey, PublicKey},
    server::Server,
};

use crate::{
    launcher_settings::{DEFAULT_PORT, Settings},
    launcher_view::{Choice, Dashboard, Field, Kind, Page},
    local_terminal::{Event, LocalTerminal},
    prepare_server,
};

#[derive(Clone, Copy)]
enum Network {
    Lan,
    Tailscale,
    Forwarded,
}

impl Network {
    fn name(self) -> &'static str {
        match self {
            Self::Lan => "Wi-Fi or Ethernet",
            Self::Tailscale => "Tailscale",
            Self::Forwarded => "Port forwarding",
        }
    }

    fn suggested_ip(self) -> Option<Ipv4Addr> {
        if matches!(self, Self::Tailscale) {
            let command = Command::new("tailscale").args(["ip", "-4"]).output();
            #[cfg(windows)]
            let command = command.or_else(|_| {
                let program = PathBuf::from(env::var_os("ProgramFiles").unwrap_or_default())
                    .join("Tailscale/tailscale.exe");
                Command::new(program).args(["ip", "-4"]).output()
            });
            let output = command.ok()?;
            return output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).trim().parse().ok())
                .flatten();
        }

        // The socket selects a local interface without sending a packet.
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
        match socket.local_addr().ok()? {
            SocketAddr::V4(address) => Some(*address.ip()),
            SocketAddr::V6(_) => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Destination {
    user: String,
    host: String,
    port: u16,
    fingerprint: Option<String>,
}

impl Destination {
    fn parse(value: &str) -> Result<Self, &'static str> {
        let mut parts = value.split_whitespace();
        let (user, address) = parts
            .next()
            .and_then(|target| target.split_once('@'))
            .filter(|(user, _)| valid_user(user))
            .ok_or("Enter an invitation or an address like bob@192.168.1.20:2222.")?;
        let (host, port) = if let Ok(socket) = address.parse::<SocketAddr>() {
            (socket.ip().to_string(), socket.port())
        } else if let Some(host) = address
            .strip_prefix('[')
            .and_then(|ip| ip.strip_suffix(']'))
        {
            (host.to_owned(), DEFAULT_PORT)
        } else if address.parse::<IpAddr>().is_ok() {
            (address.to_owned(), DEFAULT_PORT)
        } else if let Some((host, port)) = address.rsplit_once(':') {
            (
                host.to_owned(),
                port.parse().map_err(|_| "Enter a valid port.")?,
            )
        } else {
            (address.to_owned(), DEFAULT_PORT)
        };
        if !valid_host(&host) || port == 0 {
            return Err("Enter a valid IP address or server name and a port from 1 to 65535.");
        }
        let fingerprint = parts.next();
        if parts.next().is_some()
            || fingerprint.is_some_and(|value| {
                !value.strip_prefix("SHA256:").is_some_and(|hash| {
                    !hash.is_empty()
                        && hash
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte))
                })
            })
        {
            return Err("Paste the full invitation on one line.");
        }
        Ok(Self {
            user: user.to_owned(),
            host,
            port,
            fingerprint: fingerprint.map(str::to_owned),
        })
    }

    fn ssh(&self, identity: Option<&Path>, directory: &Path) -> Command {
        let mut ssh = Command::new("ssh");
        ssh.args([
            "-tt",
            "-o",
            "StrictHostKeyChecking=ask",
            "-o",
            "ConnectTimeout=10",
        ]);
        let known_hosts = directory.join("known_hosts");
        let path = known_hosts.to_string_lossy();
        #[cfg(windows)]
        let path = path.replace('\\', "/");
        let path = path.replace('\\', "\\\\").replace('"', "\\\"");
        ssh.arg("-o").arg(format!("UserKnownHostsFile=\"{path}\""));
        if let Some(path) = identity {
            ssh.args(["-o", "IdentitiesOnly=yes", "-i"]).arg(path);
        }
        ssh.arg("-p")
            .arg(self.port.to_string())
            .args(["-l", &self.user, "--", &self.host]);
        ssh
    }
}

pub async fn run() -> Result<(), Box<dyn Error>> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("Open Whisper in a terminal for the dashboard, or use 'whisper serve'.".into());
    }
    let directory = data_directory();
    let (settings, mut notice) = match Settings::load(&directory) {
        Ok(settings) => (settings, None),
        Err(error) => (
            Settings::default(),
            Some(format!("Could not read saved settings. {error}")),
        ),
    };
    let mut launcher = Launcher {
        terminal: LocalTerminal::enter()?,
        dashboard: Dashboard::new(),
        settings,
        exit_requested: false,
    };
    let options = [
        choice("h", "Host", "Start a private chat and share an invitation"),
        choice("o", "Join", "Paste an invitation or show your public key"),
        choice("s", "Settings", "Set the default port and SSH key"),
        choice("q", "Quit", "Close Whisper"),
    ];
    while !launcher.exit_requested {
        let mut home = page(Kind::Home, "Whisper", "Private chat over SSH");
        home.choices = &options;
        home.notice = notice.as_deref();
        let result = match launcher.choose(home)? {
            Some(0) => launcher.host(&directory).await,
            Some(1) => launcher.join(&directory),
            Some(2) => launcher.settings(&directory),
            _ => break,
        };
        notice = result.err().map(|error| error.to_string());
    }
    Ok(())
}

fn data_directory() -> PathBuf {
    let local = PathBuf::from(".whisper");
    if local.join("accounts").exists() {
        return local;
    }
    if let Some(previous) = env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("WhisperFriend/.whisper"))
        .filter(|path| path.join("accounts").is_file())
    {
        return previous;
    }
    local
}

struct Launcher {
    terminal: LocalTerminal,
    dashboard: Dashboard,
    settings: Settings,
    exit_requested: bool,
}

impl Launcher {
    fn event(&mut self, page: &Page<'_>) -> io::Result<Event> {
        let frame = self.dashboard.draw(self.terminal.size()?, page);
        {
            let mut out = io::stdout().lock();
            out.write_all(&frame)?;
            out.flush()?;
        }
        let event = self.terminal.read_event()?;
        if matches!(event, Event::Interrupt) {
            self.exit_requested = true;
        }
        Ok(event)
    }

    fn choose(&mut self, mut page: Page<'_>) -> io::Result<Option<usize>> {
        while !self.exit_requested {
            let len = page.choices.len();
            match self.event(&page)? {
                Event::Esc | Event::Interrupt => break,
                Event::Enter => return Ok(Some(page.selected)),
                Event::Up | Event::Char('k') => page.selected = (page.selected + len - 1) % len,
                Event::Down | Event::Tab | Event::Char('j') => {
                    page.selected = (page.selected + 1) % len;
                }
                Event::Home => page.selected = 0,
                Event::End => page.selected = len - 1,
                Event::Char(key) => {
                    let mut utf8 = [0; 4];
                    let key = key.encode_utf8(&mut utf8);
                    if let Some(index) = page
                        .choices
                        .iter()
                        .position(|choice| choice.key.eq_ignore_ascii_case(key))
                    {
                        return Ok(Some(index));
                    }
                }
                _ => {}
            }
        }
        Ok(None)
    }

    fn field<T>(
        &mut self,
        page: Page<'_>,
        label: &str,
        default: Option<&str>,
        validate: impl Fn(&str) -> Result<T, &'static str>,
    ) -> io::Result<Option<T>> {
        let mut value = String::new();
        let mut cursor = 0;
        let mut notice = page.notice;
        while !self.exit_requested {
            let view = Page {
                kind: Kind::Form,
                field: Some(Field {
                    label,
                    value: &value,
                    placeholder: default.unwrap_or(""),
                    cursor,
                }),
                notice,
                ..page
            };
            match self.event(&view)? {
                Event::Esc | Event::Interrupt => break,
                Event::Enter => {
                    let entered = value.trim();
                    match validate(if entered.is_empty() {
                        default.unwrap_or("")
                    } else {
                        entered
                    }) {
                        Ok(valid) => return Ok(Some(valid)),
                        Err(error) => notice = Some(error),
                    }
                }
                Event::Left => cursor = previous_char(&value, cursor),
                Event::Right => cursor = next_char(&value, cursor),
                Event::Home => cursor = 0,
                Event::End => cursor = value.len(),
                Event::Backspace => {
                    let start = previous_char(&value, cursor);
                    value.drain(start..cursor);
                    cursor = start;
                    notice = None;
                }
                Event::Delete => {
                    value.drain(cursor..next_char(&value, cursor));
                    notice = None;
                }
                Event::Clear => {
                    value.clear();
                    cursor = 0;
                    notice = None;
                }
                Event::Char(character) if !character.is_control() => {
                    value.insert(cursor, character);
                    cursor += character.len_utf8();
                    notice = None;
                }
                Event::Paste(text) => {
                    let text: String = text.chars().filter(|ch| !ch.is_control()).collect();
                    value.insert_str(cursor, &text);
                    cursor += text.len();
                    notice = None;
                }
                _ => {}
            }
        }
        Ok(None)
    }

    fn info(&mut self, title: &str, description: &str) -> io::Result<()> {
        let page = page(Kind::Info, title, description);
        while !self.exit_requested {
            if matches!(
                self.event(&page)?,
                Event::Enter | Event::Esc | Event::Interrupt
            ) {
                break;
            }
        }
        Ok(())
    }

    fn connect(
        &mut self,
        destination: &Destination,
        identity: Option<&Path>,
        directory: &Path,
    ) -> io::Result<()> {
        self.terminal.suspend()?;
        if let Some(fingerprint) = &destination.fingerprint {
            println!("If SSH asks you to trust this server, compare its fingerprint.");
            println!("{fingerprint}\n");
        }
        let status = destination.ssh(identity, directory).status();
        self.terminal.resume()?;
        self.dashboard.reset();
        match status {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => self.info("Connection closed", &format!("SSH exited with {status}.")),
            Err(error) => self.info(
                "Could not run SSH",
                &format!("Check that OpenSSH is installed. {error}"),
            ),
        }
    }

    async fn host(&mut self, directory: &Path) -> Result<(), Box<dyn Error>> {
        let options = [
            choice(
                "w",
                "Wi-Fi or Ethernet",
                "Both computers are on the same network",
            ),
            choice("t", "Tailscale", "Reach this computer over Tailscale"),
            choice(
                "p",
                "Port forwarding",
                "Route a public TCP port to this computer",
            ),
            choice("b", "Back", "Return to the dashboard"),
        ];
        let mut menu = page(
            Kind::Menu,
            "Host",
            "How will your friend reach this computer?",
        );
        menu.choices = &options;
        let network = match self.choose(menu)? {
            Some(0) => Network::Lan,
            Some(1) => Network::Tailscale,
            Some(2) => Network::Forwarded,
            _ => return Ok(()),
        };
        let suggested = network.suggested_ip().map(|ip| ip.to_string());
        let address_note = match network {
            Network::Tailscale if suggested.is_none() => {
                "Tailscale did not report an address. Start it or enter your Tailscale IPv4."
            }
            Network::Tailscale => "Both devices need access to this computer in Tailscale.",
            Network::Lan => "Use the IPv4 address of your Wi-Fi or Ethernet adapter.",
            Network::Forwarded => "Use the local IPv4 address your router will forward to.",
        };
        let Some(ip) = self.field(
            page(Kind::Form, network.name(), address_note),
            "Local IPv4 address",
            suggested.as_deref(),
            |value| {
                let ip: Ipv4Addr = value.parse().map_err(|_| "Enter an IPv4 address.")?;
                if ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() {
                    return Err("Use the IPv4 address of one network adapter.");
                }
                Ok(ip)
            },
        )?
        else {
            return Ok(());
        };
        let Some(port) = self.field(
            page(
                Kind::Form,
                network.name(),
                "Choose the port Whisper will listen on.",
            ),
            "Listen port",
            Some(&self.settings.port.to_string()),
            parse_port,
        )?
        else {
            return Ok(());
        };
        let address = SocketAddr::from((ip, port));
        let published_host = if matches!(network, Network::Forwarded) {
            let rules = [
                format!("Router rule   TCP {port} -> {address}"),
                format!("Allow TCP {port} in this computer's firewall if needed."),
                "Check that your router has a public IPv4 or an upstream forwarding rule.".into(),
            ];
            let mut form = page(
                Kind::Form,
                "Port forwarding",
                "Enter the public address your friend will use. Enter on an empty field looks it up with ipify.",
            );
            form.lines = &rules;
            let Some(host) = self.field(form, "Public IPv4 or DNS name", None, |value| {
                if value.is_empty() {
                    public_ipv4().ok_or("Public IPv4 lookup failed. Enter the address manually.")
                } else if !value.contains(':') && valid_host(value) {
                    Ok(value.to_owned())
                } else {
                    Err("Enter the public IPv4 or DNS name without a port.")
                }
            })?
            else {
                return Ok(());
            };
            host
        } else {
            ip.to_string()
        };

        let user = if directory.join("accounts").exists() {
            let accounts = [format!(
                "Accounts   {}",
                directory.join("accounts").display()
            )];
            let mut form = page(Kind::Form, "Host account", "Choose your existing account.");
            form.lines = &accounts;
            let Some(user) = self.field(form, "Your account name", Some("alice"), |user| {
                valid_user(user)
                    .then(|| user.to_owned())
                    .ok_or("Enter the SSH account name from the accounts file.")
            })?
            else {
                return Ok(());
            };
            user
        } else {
            let Some(key) = self.field(
                page(
                    Kind::Form,
                    "Invite your friend",
                    "You will join as Alice. Ask your friend to choose Join, then Show my public key.",
                ),
                "Bob's public key",
                None,
                |value| PublicKey::from_openssh(value).map_err(|_| "Paste a full OpenSSH public key line."),
            )? else {
                return Ok(());
            };
            set_up_pair(directory, key)?;
            "alice".to_owned()
        };

        let preferred_key = directory.join(&user);
        let identity = if preferred_key.is_file() {
            Some(preferred_key)
        } else {
            let Some(key) = self.field(
                page(
                    Kind::Form,
                    "Host identity",
                    "Press Enter on an empty field to use the OpenSSH defaults.",
                ),
                "Private key file",
                None,
                |value| {
                    if value.is_empty() {
                        Ok(None)
                    } else {
                        existing_key(value).map(Some)
                    }
                },
            )?
            else {
                return Ok(());
            };
            key
        };

        let mut instance = prepare_server(directory, &address.to_string()).await?;
        let partner = instance
            .server
            .chat
            .partner(&user)
            .filter(|name| valid_user(name))
            .ok_or("Choose an account with a conversation partner in .whisper/accounts.")?;
        let invite = format!("{partner}@{published_host}:{port} {}", instance.fingerprint);
        let local = Destination {
            user,
            host: ip.to_string(),
            port,
            fingerprint: Some(instance.fingerprint),
        };
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let running = tokio::spawn(async move {
            let server = instance
                .server
                .run_on_socket(instance.config, &instance.listener);
            let handle = server.handle();
            let (result, _) = tokio::join!(server, async move {
                let _ = stopped.await;
                handle.shutdown("Whisper server stopped by the host".to_owned());
            });
            result
        });
        let result = self.host_panel(
            directory,
            network,
            address,
            &invite,
            &local,
            identity.as_deref(),
        );
        let _ = stop.send(());
        running.await??;
        result?;
        Ok(())
    }

    fn host_panel(
        &mut self,
        directory: &Path,
        network: Network,
        address: SocketAddr,
        invite: &str,
        local: &Destination,
        identity: Option<&Path>,
    ) -> io::Result<()> {
        let lines = [format!("{}   {address}", network.name()), invite.to_owned()];
        let options = [
            choice(
                "o",
                "Open my chat",
                "Join the running server with your account",
            ),
            choice(
                "c",
                "Copy invitation",
                "Send the full invitation to your friend",
            ),
            choice("x", "Stop server", "Disconnect guests and return home"),
        ];
        let mut notice = None;
        loop {
            let description = if address.ip().is_loopback() {
                "This address is reachable only from this computer."
            } else {
                "Share the invitation with your friend. They can paste it in Join."
            };
            let mut menu = page(Kind::Menu, "Server running", description);
            menu.lines = &lines;
            menu.choices = &options;
            menu.notice = notice.as_deref();
            match self.choose(menu)? {
                Some(0) => self.connect(local, identity, directory)?,
                Some(1) => notice = Some(copy_notice(invite, "Invitation copied.")),
                _ => return Ok(()),
            }
        }
    }

    fn join(&mut self, directory: &Path) -> Result<(), Box<dyn Error>> {
        let generated = directory.join("client_key");
        let mut identity = self
            .settings
            .identity
            .clone()
            .unwrap_or_else(|| automatic_key(&generated));
        let options = [
            choice(
                "i",
                "Paste invitation",
                "Also accepts a manual name@host:port address",
            ),
            choice(
                "p",
                "Show my public key",
                "Send your public key to the host before joining",
            ),
            choice(
                "e",
                "Choose an existing SSH key",
                "Use a different key for this session",
            ),
            choice("b", "Back", "Return to the dashboard"),
        ];
        loop {
            let details = [format!("SSH key   {}", identity.display())];
            let mut menu = page(Kind::Menu, "Join", "Connect to a Whisper server.");
            menu.lines = &details;
            menu.choices = &options;
            match self.choose(menu)? {
                Some(0) => {
                    if let Some(destination) = self.field(
                        page(
                            Kind::Form,
                            "Join",
                            "Paste the invitation or enter name@host:port.",
                        ),
                        "Invitation or address",
                        None,
                        Destination::parse,
                    )? {
                        ensure_client_key(&identity, &generated)?;
                        self.connect(&destination, Some(&identity), directory)?;
                    }
                }
                Some(1) => {
                    ensure_client_key(&identity, &generated)?;
                    let key = PrivateKey::read_openssh_file(&identity)?;
                    let text = key.public_key().to_openssh()?;
                    self.public_key(&text)?;
                }
                Some(2) => {
                    if let Some(path) = self.field(
                        page(
                            Kind::Form,
                            "SSH identity",
                            "Enter the path to the private key you want to use.",
                        ),
                        "Private key file",
                        None,
                        existing_key,
                    )? {
                        identity = path;
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn public_key(&mut self, key: &str) -> io::Result<()> {
        let choices = [
            choice("c", "Copy public key", "Share it with the host"),
            choice("b", "Back", "Return to Join"),
        ];
        let lines = [key.to_owned()];
        let mut notice = None;
        loop {
            let mut menu = page(
                Kind::Menu,
                "My public key",
                "Send this public key to the host.",
            );
            menu.choices = &choices;
            menu.lines = &lines;
            menu.notice = notice.as_deref();
            if self.choose(menu)? != Some(0) {
                return Ok(());
            }
            notice = Some(copy_notice(key, "Public key copied."));
        }
    }

    fn settings(&mut self, directory: &Path) -> Result<(), Box<dyn Error>> {
        let choices = [
            choice(
                "p",
                "Default hosting port",
                "Choose the starting value for a new server",
            ),
            choice("e", "Default SSH key", "Use an existing key when joining"),
            choice(
                "a",
                "Automatic SSH key",
                "Let Whisper select or create a key",
            ),
            choice("b", "Back", "Return to the dashboard"),
        ];
        let mut notice = None;
        loop {
            let current_port = self.settings.port.to_string();
            let identity = self.settings.identity.as_deref();
            let lines = [
                format!("Hosting port   {current_port}"),
                format!(
                    "Join key       {}",
                    identity.map_or_else(|| "Automatic".into(), |path| path.display().to_string())
                ),
            ];
            let mut menu = page(Kind::Menu, "Settings", "Defaults for hosting and joining.");
            menu.lines = &lines;
            menu.choices = &choices;
            menu.notice = notice;
            let settings = match self.choose(menu)? {
                Some(0) => {
                    let Some(port) = self.field(
                        page(
                            Kind::Form,
                            "Hosting port",
                            "Use a TCP port from 1 to 65535.",
                        ),
                        "Default port",
                        Some(&current_port),
                        parse_port,
                    )?
                    else {
                        continue;
                    };
                    Settings {
                        port,
                        identity: self.settings.identity.clone(),
                    }
                }
                Some(1) => {
                    let Some(identity) = self.field(
                        page(
                            Kind::Form,
                            "Default SSH key",
                            "Enter the path to an existing private key.",
                        ),
                        "Private key file",
                        None,
                        existing_key,
                    )?
                    else {
                        continue;
                    };
                    Settings {
                        port: self.settings.port,
                        identity: Some(std::path::absolute(identity)?),
                    }
                }
                Some(2) => Settings {
                    port: self.settings.port,
                    identity: None,
                },
                _ => return Ok(()),
            };
            settings.save(directory)?;
            self.settings = settings;
            notice = Some("Settings saved.");
        }
    }
}

fn page<'a>(kind: Kind, title: &'a str, description: &'a str) -> Page<'a> {
    Page {
        kind,
        title,
        description,
        lines: &[],
        choices: &[],
        selected: 0,
        field: None,
        notice: None,
    }
}

const fn choice<'a>(key: &'a str, label: &'a str, detail: &'a str) -> Choice<'a> {
    Choice { key, label, detail }
}

fn previous_char(value: &str, cursor: usize) -> usize {
    value[..cursor]
        .char_indices()
        .next_back()
        .map_or(0, |(index, _)| index)
}

fn next_char(value: &str, cursor: usize) -> usize {
    value[cursor..]
        .chars()
        .next()
        .map_or(cursor, |ch| cursor + ch.len_utf8())
}

fn parse_port(value: &str) -> Result<u16, &'static str> {
    value
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or("Enter a port from 1 to 65535.")
}

fn existing_key(value: &str) -> Result<PathBuf, &'static str> {
    let path = PathBuf::from(value.trim_matches('"'));
    path.is_file().then_some(path).ok_or("Key file not found.")
}

fn automatic_key(generated: &Path) -> PathBuf {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join("id_whisper_friend"))
        .filter(|earlier| !generated.exists() && earlier.is_file())
        .unwrap_or_else(|| generated.to_owned())
}

fn copy_notice(value: &str, success: &str) -> String {
    let result = (|| {
        #[cfg(windows)]
        let mut command = Command::new("clip");
        #[cfg(target_os = "macos")]
        let mut command = Command::new("pbcopy");
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut command = if env::var_os("WAYLAND_DISPLAY").is_some() {
            Command::new("wl-copy")
        } else {
            let mut clipboard = Command::new("xclip");
            clipboard.args(["-selection", "clipboard"]);
            clipboard
        };

        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("clipboard input is piped");
        #[cfg(windows)]
        let written = stdin.write_all(
            &std::iter::once(0xfeff_u16)
                .chain(value.encode_utf16())
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        #[cfg(unix)]
        let written = stdin.write_all(value.as_bytes());
        drop(stdin);
        let status = child.wait()?;
        written?;
        Ok::<_, io::Error>(status.success())
    })();
    match result {
        Ok(true) => success.to_owned(),
        _ => "Clipboard unavailable. Select and copy the text in your terminal.".into(),
    }
}

fn set_up_pair(directory: &Path, bob: PublicKey) -> Result<(), Box<dyn Error>> {
    fs::create_dir_all(directory)?;
    let alice_path = directory.join("alice");
    create_client_key(&alice_path)?;
    let alice = PrivateKey::read_openssh_file(&alice_path)?;
    if alice.public_key().key_data() == bob.key_data() {
        return Err("Bob needs a different SSH key from Alice.".into());
    }
    let accounts = directory.join("accounts");
    let contents = format!(
        "alice bob {}\nbob alice {}\n",
        alice.public_key().to_openssh()?,
        bob.to_openssh()?
    );
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&accounts)?;
    if let Err(error) = file
        .write_all(contents.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        fs::remove_file(accounts)?;
        return Err(error.into());
    }
    Ok(())
}

fn ensure_client_key(identity: &Path, generated: &Path) -> Result<(), Box<dyn Error>> {
    if !identity.is_file() {
        if identity != generated {
            return Err("The selected SSH key file is missing.".into());
        }
        create_client_key(identity)?;
    }
    Ok(())
}

fn create_client_key(path: &Path) -> Result<(), Box<dyn Error>> {
    if path.try_exists()? {
        return Ok(());
    }
    fs::create_dir_all(path.parent().expect("client key has a data directory"))?;
    let extension = format!("{:016x}.tmp", rand::random::<u64>());
    let private = path.with_extension(&extension);
    let public = path.with_extension(format!("{extension}.pub"));
    // fixed: OpenSSH applies the private key permissions it requires on Windows.
    let output = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&private)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            format!("Could not run ssh-keygen. Check that OpenSSH is installed. {error}")
        })?;
    let result = if output.status.success() {
        match fs::hard_link(&private, path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    } else {
        Err(format!(
            "Could not create an SSH key. {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    };
    let cleanup = [private, public].map(|temporary| match fs::remove_file(temporary) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    });
    result?;
    for removed in cleanup {
        removed?;
    }
    Ok(())
}

fn public_ipv4() -> Option<String> {
    let output = Command::new("curl")
        .args(["-fsS", "-4", "--max-time", "5", "https://api.ipify.org"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let ip: Ipv4Addr = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .ok()?;
    Some(ip.to_string())
}

fn valid_user(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with(['-', '.'])
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn valid_host(value: &str) -> bool {
    value.parse::<IpAddr>().is_ok()
        || value.trim_end_matches('.').split('.').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn accepts_invites_addresses_and_existing_keys() {
        let invite = Destination::parse("bob@chat.example.net:2244 SHA256:abc+/").unwrap();
        let command = invite.ssh(Some(Path::new("key with spaces")), Path::new("data files"));
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "-tt",
                "-o",
                "StrictHostKeyChecking=ask",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "UserKnownHostsFile=\"data files/known_hosts\"",
                "-o",
                "IdentitiesOnly=yes",
                "-i",
                "key with spaces",
                "-p",
                "2244",
                "-l",
                "bob",
                "--",
                "chat.example.net",
            ]
            .map(OsStr::new)
        );
        assert_eq!(invite.fingerprint.as_deref(), Some("SHA256:abc+/"));
        assert_eq!(Destination::parse("bob@[::1]:2222").unwrap().host, "::1");
        assert_eq!(
            Destination::parse("bob@127.0.0.1").unwrap().port,
            DEFAULT_PORT
        );
        assert!(Destination::parse("bob@-oProxyCommand=x").is_err());
        assert!(Destination::parse("bob@host:0").is_err());
        assert!(Destination::parse("bob@host extra words").is_err());
    }
}
