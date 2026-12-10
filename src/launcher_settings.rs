use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const DEFAULT_PORT: u16 = 2222;

#[derive(Debug, PartialEq, Eq)]
pub struct Settings {
    pub port: u16,
    pub identity: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            identity: None,
        }
    }
}

impl Settings {
    pub fn load(directory: &Path) -> io::Result<Self> {
        let contents = match fs::read_to_string(directory.join("settings")) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };

        let mut port = None;
        let mut identity = None;
        for line in contents.lines() {
            match line.split_once('=') {
                Some(("port", value)) if port.is_none() => {
                    port = Some(
                        value
                            .parse::<u16>()
                            .ok()
                            .filter(|port| *port != 0)
                            .ok_or_else(|| invalid_data("Settings contain an invalid port."))?,
                    );
                }
                Some(("identity", value)) if identity.is_none() && valid_path(value) => {
                    identity = Some(PathBuf::from(value));
                }
                _ => {
                    return Err(invalid_data(
                        "Settings contain an invalid or repeated field.",
                    ));
                }
            }
        }

        Ok(Self {
            port: port.ok_or_else(|| invalid_data("Settings are missing the port."))?,
            identity,
        })
    }

    pub fn save(&self, directory: &Path) -> io::Result<()> {
        if self.port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Enter a port from 1 to 65535.",
            ));
        }

        let mut contents = format!("port={}\n", self.port);
        if let Some(identity) = &self.identity {
            let path = identity
                .to_str()
                .filter(|path| valid_path(path))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Enter a valid SSH key file path.",
                    )
                })?;
            contents.push_str("identity=");
            contents.push_str(path);
            contents.push('\n');
        }

        fs::create_dir_all(directory)?;
        let path = directory.join("settings");
        let temporary = path.with_extension(format!("{:016x}.tmp", rand::random::<u64>()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        let written = file
            .write_all(contents.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);

        // fixed: replace the published settings only after writing the full file.
        let saved = written.and_then(|()| fs::rename(&temporary, path));
        if saved.is_err() {
            let _ = fs::remove_file(temporary);
        }
        saved
    }
}

fn valid_path(path: &str) -> bool {
    !path.is_empty() && !path.chars().any(char::is_control)
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopens_replaced_settings_and_rejects_malformed_data() {
        let directory =
            std::env::temp_dir().join(format!("whisper-settings-{:016x}", rand::random::<u64>()));
        assert_eq!(Settings::load(&directory).unwrap(), Settings::default());

        let mut settings = Settings {
            port: 2301,
            identity: Some(PathBuf::from("keys/private key=name")),
        };
        settings.save(&directory).unwrap();
        assert_eq!(Settings::load(&directory).unwrap(), settings);

        settings.identity = None;
        settings.save(&directory).unwrap();
        assert_eq!(Settings::load(&directory).unwrap(), settings);

        let path = directory.join("settings");
        fs::write(&path, "port=0\n").unwrap();
        assert_eq!(
            Settings::load(&directory).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::remove_file(path).unwrap();
        fs::remove_dir(directory).unwrap();
    }
}
