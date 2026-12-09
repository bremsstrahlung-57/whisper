use std::{error::Error, fs, io, io::Write, path::Path};

use russh::keys::{Algorithm, PrivateKey, ssh_key};

pub fn load_or_create(path: &Path) -> Result<PrivateKey, Box<dyn Error>> {
    match PrivateKey::read_openssh_file(path) {
        Ok(key) => return Ok(key),
        Err(ssh_key::Error::Io(io::ErrorKind::NotFound)) => {}
        Err(error) => return Err(error.into()),
    }

    let key = PrivateKey::random(&mut rand::thread_rng(), Algorithm::Ed25519)?;
    let pem = key.to_openssh(ssh_key::LineEnding::LF)?;
    let temp = path.with_extension(format!("{:016x}.tmp", rand::random::<u64>()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let written = file
        .write_all(pem.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);

    // fixed: publish the complete key without replacing a key from another startup.
    let installed = written.and_then(|()| fs::hard_link(&temp, path));
    fs::remove_file(temp)?;
    match installed {
        Ok(()) => Ok(key),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            Ok(PrivateKey::read_openssh_file(path)?)
        }
        Err(error) => Err(error.into()),
    }
}
