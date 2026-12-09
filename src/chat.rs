use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{Arc, Mutex},
};

use russh::keys::PublicKey;
use tokio::sync::mpsc;

pub struct Chat {
    accounts: HashMap<String, Account>,
}

struct Account {
    key: PublicKey,
    partner: Option<String>,
    inboxes: Mutex<Vec<mpsc::WeakSender<Arc<Message>>>>,
}

pub struct Message {
    pub sender: String,
    recipient: String,
    pub body: String,
}

pub enum SendError {
    NoPartner,
    Offline,
    Busy,
}

impl Chat {
    pub fn from_accounts(config: &str) -> io::Result<Self> {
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
                inboxes: Mutex::default(),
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
        Ok(Self { accounts })
    }

    pub fn accepts_key(&self, username: &str, key: &PublicKey) -> bool {
        self.accounts
            .get(username)
            .is_some_and(|account| account.key.key_data() == key.key_data())
    }

    pub fn join(
        &self,
        username: &str,
    ) -> (mpsc::Sender<Arc<Message>>, mpsc::Receiver<Arc<Message>>) {
        let (sender, receiver) = mpsc::channel(64);
        let mut inboxes = self.accounts[username].inboxes.lock().unwrap();
        inboxes.retain(|inbox| inbox.upgrade().is_some_and(|sender| !sender.is_closed()));
        inboxes.push(sender.downgrade());
        (sender, receiver)
    }

    pub fn send(&self, sender: &str, body: String) -> Result<(), SendError> {
        let recipient = self.accounts[sender]
            .partner
            .as_ref()
            .ok_or(SendError::NoPartner)?;
        let message = Arc::new(Message {
            sender: sender.to_owned(),
            recipient: recipient.clone(),
            body,
        });
        let mut inboxes = self.accounts[&message.recipient].inboxes.lock().unwrap();
        let mut delivered = false;
        let mut busy = false;
        inboxes.retain(|inbox| {
            let Some(inbox) = inbox.upgrade() else {
                return false;
            };
            match inbox.try_send(message.clone()) {
                Ok(()) => delivered = true,
                Err(mpsc::error::TrySendError::Full(_)) => busy = true,
                Err(mpsc::error::TrySendError::Closed(_)) => return false,
            }
            true
        });
        if delivered {
            Ok(())
        } else if busy {
            Err(SendError::Busy)
        } else {
            Err(SendError::Offline)
        }
    }
}
