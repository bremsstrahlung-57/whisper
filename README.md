# Whisper

Whisper runs a private chat over SSH on `127.0.0.1:2222`. Each account can send messages to one configured partner while both are connected.

## Try it locally on Windows

From the project directory, create two SSH identities for testing.

```powershell
New-Item -ItemType Directory -Force .whisper | Out-Null
ssh-keygen -t ed25519 -f .whisper/alice
ssh-keygen -t ed25519 -f .whisper/bob
@(
    "alice bob $(Get-Content .whisper/alice.pub)"
    "bob alice $(Get-Content .whisper/bob.pub)"
) | Set-Content -Encoding utf8 .whisper/accounts
```

Each line in `.whisper/accounts` contains the account name, its partner, and the contents of the account's public key file. Partners must list each other. Use `-` as the partner for an account that can sign in but has nobody to chat with. Add only public keys from people you intend to invite. Restart Whisper after changing the file.

Start the server. The PowerShell setting is useful if the dependency build reports that NASM is missing.

```powershell
$env:AWS_LC_SYS_PREBUILT_NASM = '1'
cargo run
```

The server creates its identity in `.whisper/host_key` the first time it starts and uses that file on later starts. Keep `.whisper` in a directory only you can access. It contains private keys.

Open a terminal for each account. These commands save the server identity in `.whisper/known_hosts`, separate from identities saved by earlier runs with the default SSH settings. SSH asks you to trust the identity on the first connection. Type a line and press Enter to send it.

```powershell
ssh -T -o UserKnownHostsFile=.whisper/known_hosts -o StrictHostKeyChecking=ask -o IdentitiesOnly=yes -i .whisper/alice -p 2222 alice@127.0.0.1
ssh -T -o UserKnownHostsFile=.whisper/known_hosts -o StrictHostKeyChecking=ask -o IdentitiesOnly=yes -i .whisper/bob -p 2222 bob@127.0.0.1
```

If your partner is offline, Whisper shows an error. You can resend the message after they reconnect.
