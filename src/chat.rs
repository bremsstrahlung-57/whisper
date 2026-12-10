use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Seek, SeekFrom, Write},
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use russh::keys::PublicKey;
use tokio::sync::mpsc;

pub const MAX_MESSAGE_BYTES: usize = 4096;
pub const HISTORY_LIMIT: usize = 200;

pub struct Chat {
    accounts: HashMap<String, Account>,
    state: Mutex<ChatState>,
}

struct Account {
    key: PublicKey,
    partner: Option<String>,
}

struct ChatState {
    file: File,
    storage_failed: bool,
    recent: HashMap<String, VecDeque<Arc<Message>>>,
    inboxes: HashMap<String, Vec<mpsc::Sender<Arc<Message>>>>,
}

#[derive(Debug)]
pub struct Message {
    pub sender: String,
    recipient: String,
    pub body: String,
    pub sent_at: u64,
}

#[derive(Debug)]
pub enum SendError {
    NoPartner,
    InvalidMessage,
    Storage(io::Error),
}

impl Chat {
    pub fn open(config: &str, history_path: &Path) -> io::Result<Self> {
        let mut accounts = HashMap::new();
        let mut keys = HashSet::new();
        for (index, line) in config
            .strip_prefix('\u{feff}')
            .unwrap_or(config)
            .lines()
            .enumerate()
        {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            let invalid = |reason| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Account line {}: {reason}", index + 1),
                )
            };
            let (name, rest) = line
                .split_once(char::is_whitespace)
                .ok_or_else(|| invalid("expected a name, partner, and public key"))?;
            let (partner, key) = rest
                .trim_start()
                .split_once(char::is_whitespace)
                .ok_or_else(|| invalid("expected a partner and public key"))?;
            if name == "-" || name.chars().any(char::is_control) || name == partner {
                return Err(invalid("invalid account name or self-pairing"));
            }
            let key = PublicKey::from_openssh(key.trim_start())
                .map_err(|_| invalid("expected an OpenSSH public key"))?;
            if !keys.insert(key.to_bytes().map_err(|_| invalid("invalid public key"))?) {
                return Err(invalid("a public key can only belong to one account"));
            }
            let account = Account {
                key,
                partner: (partner != "-").then(|| partner.to_owned()),
            };
            if accounts.insert(name.to_owned(), account).is_some() {
                return Err(invalid("duplicate account name"));
            }
        }

        for (name, account) in &accounts {
            if let Some(partner) = &account.partner {
                let other_partner = accounts
                    .get(partner)
                    .and_then(|other| other.partner.as_ref());
                if other_partner != Some(name) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{name} and {partner} must list each other as partners"),
                    ));
                }
            }
        }
        let state = ChatState::open(history_path, &accounts)?;
        Ok(Self {
            accounts,
            state: Mutex::new(state),
        })
    }

    pub fn accepts_key(&self, username: &str, key: &PublicKey) -> bool {
        self.accounts
            .get(username)
            .is_some_and(|account| account.key.key_data() == key.key_data())
    }

    pub fn partner(&self, username: &str) -> Option<&str> {
        self.accounts.get(username)?.partner.as_deref()
    }

    pub fn join(
        &self,
        username: &str,
    ) -> (
        Option<String>,
        Vec<Arc<Message>>,
        mpsc::Receiver<Arc<Message>>,
    ) {
        let (sender, receiver) = mpsc::channel(64);
        let mut state = self.state.lock().unwrap();
        let history = state
            .recent
            .get(username)
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let inboxes = state.inboxes.entry(username.to_owned()).or_default();
        inboxes.retain(|inbox| !inbox.is_closed());
        inboxes.push(sender);
        (self.accounts[username].partner.clone(), history, receiver)
    }

    pub fn send(&self, sender: &str, body: String) -> Result<(), SendError> {
        let recipient = self.accounts[sender]
            .partner
            .as_ref()
            .ok_or(SendError::NoPartner)?;
        if !Message::valid_body(&body) {
            return Err(SendError::InvalidMessage);
        }
        // cut: hold one lock while saving, upgrade when disk writes delay other conversations.
        let mut state = self.state.lock().unwrap();
        let message = Arc::new(Message {
            sender: sender.to_owned(),
            recipient: recipient.clone(),
            body,
            sent_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        });
        state.save(&message).map_err(SendError::Storage)?;
        ChatState::remember(&mut state.recent, &message);
        for username in [&message.sender, &message.recipient] {
            if let Some(inboxes) = state.inboxes.get_mut(username) {
                inboxes.retain(|inbox| inbox.try_send(message.clone()).is_ok());
            }
        }
        Ok(())
    }
}

impl ChatState {
    fn open(path: &Path, accounts: &HashMap<String, Account>) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path)?;
        file.try_lock()?;
        let mut state = Self {
            file,
            storage_failed: false,
            recent: HashMap::new(),
            inboxes: HashMap::new(),
        };
        let mut reader = BufReader::new(&mut state.file);
        let mut record = Vec::new();
        let mut complete_bytes = 0;
        loop {
            record.clear();
            let count = reader.read_until(b'\n', &mut record)?;
            let Some(line) = record.strip_suffix(b"\n") else {
                break;
            };
            let message = Message::from_record(line).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Invalid message record at byte {complete_bytes}"),
                )
            })?;
            if accounts
                .get(&message.sender)
                .and_then(|account| account.partner.as_ref())
                == Some(&message.recipient)
            {
                Self::remember(&mut state.recent, &Arc::new(message));
            }
            complete_bytes += count as u64;
        }
        // fixed: a crash can leave part of the final record, even part of a UTF-8 character.
        if !record.is_empty() {
            state.file.set_len(complete_bytes)?;
            state.file.sync_all()?;
        }
        state.file.seek(SeekFrom::Start(complete_bytes))?;
        Ok(state)
    }

    fn save(&mut self, message: &Message) -> io::Result<()> {
        if self.storage_failed {
            return Err(io::Error::other("Message history needs to be reopened"));
        }
        let offset = self.file.stream_position()?;
        let record = format!(
            "{}\t{}\t{}\t{}\n",
            message.sent_at, message.sender, message.recipient, message.body
        );
        let result = self
            .file
            .write_all(record.as_bytes())
            .and_then(|()| self.file.sync_all());
        if result.is_err() {
            self.storage_failed = self
                .file
                .set_len(offset)
                .and_then(|()| self.file.seek(SeekFrom::Start(offset)))
                .and_then(|_| self.file.sync_all())
                .is_err();
        }
        result
    }

    fn remember(recent: &mut HashMap<String, VecDeque<Arc<Message>>>, message: &Arc<Message>) {
        for username in [&message.sender, &message.recipient] {
            let history = recent.entry(username.clone()).or_default();
            if history.len() == HISTORY_LIMIT {
                history.pop_front();
            }
            history.push_back(message.clone());
        }
    }
}

impl Message {
    fn from_record(record: &[u8]) -> Option<Self> {
        let mut fields = std::str::from_utf8(record).ok()?.splitn(4, '\t');
        let sent_at = fields.next()?.parse().ok()?;
        let sender = fields.next()?.to_owned();
        let recipient = fields.next()?.to_owned();
        let body = fields.next()?.to_owned();
        Self::valid_body(&body).then_some(Self {
            sender,
            recipient,
            body,
            sent_at,
        })
    }

    fn valid_body(body: &str) -> bool {
        body.len() <= MAX_MESSAGE_BYTES
            && !body.trim().is_empty()
            && !body.chars().any(char::is_control)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::{Algorithm, PrivateKey};

    #[test]
    fn incomplete_record_is_discarded_before_appending() {
        let path = std::env::temp_dir().join(format!("whisper-history-{}", rand::random::<u64>()));
        let key = || {
            PrivateKey::random(&mut rand::thread_rng(), Algorithm::Ed25519)
                .unwrap()
                .public_key()
                .to_openssh()
                .unwrap()
        };
        let accounts = format!("alice bob {}\nbob alice {}\n", key(), key());
        std::fs::write(&path, b"0\talice\tbob\tbefore\n1\talice\tbob\t\xf0\x9f").unwrap();

        {
            let chat = Chat::open(&accounts, &path).unwrap();
            assert!(Chat::open(&accounts, &path).is_err());
            let (_, history, mut live) = chat.join("bob");
            assert_eq!(history.len(), 1);
            assert_eq!(history[0].body, "before");
            chat.send("alice", "after".to_owned()).unwrap();
            assert_eq!(live.try_recv().unwrap().body, "after");
        }

        let chat = Chat::open(&accounts, &path).unwrap();
        let (_, history, mut live) = chat.join("bob");
        let bodies: Vec<_> = history
            .iter()
            .map(|message| message.body.as_str())
            .collect();
        assert_eq!(bodies, ["before", "after"]);
        assert!(matches!(
            live.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        drop(chat);
        std::fs::remove_file(path).unwrap();
    }
}
