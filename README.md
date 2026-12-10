# Whisper

Whisper is a full-screen terminal chat over SSH. Each invited account can chat with one configured partner. Messages sent while your partner is offline appear when they connect.

## Open the dashboard

From the project directory, run:

```powershell
$env:AWS_LC_SYS_PREBUILT_NASM = '1'
cargo run -- menu
```

The full-screen dashboard opens in an interactive terminal. Use the arrow keys, Tab, or `j` and `k` to move, Enter to select, and Esc to go back. From the home screen, press `h` for Host, `o` for Join, `s` for Settings, or `q` to quit. You can also run `whisper menu` using the compiled executable. Running `whisper` in a terminal opens the same dashboard when `WHISPER_LISTEN` is unset.

1. Ask your friend to open **Join** on their computer and show their public key. They send that public key to the host. Whisper creates a key on first use. To use an existing key, select its private key file in **Settings**.
2. On the host, open **Host**. Select a connection method, confirm the local address and port, and paste your friend's public key when setting up a fresh server. Whisper uses your saved accounts on later starts.
3. From the running server panel, copy the invitation and send it to your friend. Open your chat as the host. Your friend opens **Join** and pastes the full invitation. Compare the server's fingerprint when SSH asks you to trust it.
4. Closing the SSH chat returns you to the dashboard. From the running server panel, choose to stop the server or press Esc to disconnect your friend and return home.

| Start a server with | What you need |
| --- | --- |
| Wi-Fi or Ethernet | Both computers on the same local network. Confirm the host's local IPv4. |
| Tailscale | Tailscale running on both devices with access to the host. Confirm the detected Tailscale IP. |
| Port forwarding | A public address and a router rule forwarding the TCP port shown by the launcher. Enter the public address or let the launcher look up your public IPv4. For a server with its own public IP, allow the port in its firewall. |

The launcher runs the installed OpenSSH client when you join. An ordinary SSH client can also join using the username, address, port, and fingerprint from the invitation. Configure router forwarding and firewall rules on the host network before sharing a public invitation.

**Settings** saves the default host port and your preferred SSH key file for joining. The host port starts at `2222`. Whisper stores the key file path in `.whisper/settings`. The launcher normally uses `.whisper` in the current directory. On Windows, if that directory has no accounts file, it also recognizes an existing `%LOCALAPPDATA%\WhisperFriend\.whisper` setup.

## Manual setup and direct server mode on Windows

From the project directory, create two SSH keys for testing. If you already have these test keys, keep them and run only the command that writes the accounts file.

```powershell
New-Item -ItemType Directory -Force .whisper | Out-Null
ssh-keygen -t ed25519 -f .whisper/alice
ssh-keygen -t ed25519 -f .whisper/bob
@(
    "alice bob $(Get-Content .whisper/alice.pub)"
    "bob alice $(Get-Content .whisper/bob.pub)"
) | Set-Content -Encoding utf8 .whisper/accounts
```

Each line in `.whisper/accounts` contains an account name, its partner's name, and the contents of the account's public key file. Partners must list each other. Use `-` as the partner for an account with nobody to chat with. Restart Whisper after changing the file.

Start the server. The PowerShell setting is useful if the dependency build reports that NASM is missing.

```powershell
$env:AWS_LC_SYS_PREBUILT_NASM = '1'
cargo run -- serve
```

Whisper listens on `127.0.0.1:2222` by default. It creates its SSH host key in `.whisper/host_key` on first launch and reuses that key across restarts.

Open a terminal for each account. SSH asks you to verify the server's fingerprint the first time you connect and saves the host identity in `.whisper/known_hosts`. To check the fingerprint on the server, run `ssh-keygen -y -f .whisper/host_key | ssh-keygen -l -f -`.

```powershell
ssh -tt -o UserKnownHostsFile=.whisper/known_hosts -o StrictHostKeyChecking=ask -o IdentitiesOnly=yes -i .whisper/alice -p 2222 alice@127.0.0.1
ssh -tt -o UserKnownHostsFile=.whisper/known_hosts -o StrictHostKeyChecking=ask -o IdentitiesOnly=yes -i .whisper/bob -p 2222 bob@127.0.0.1
```

## Connect directly with OpenSSH

1. Ask your friend to run `ssh-keygen -t ed25519 -f "$HOME/id_whisper"` on their device and send you the contents of `id_whisper.pub`. Their private key stays on their device.
2. Set your friend's public key on Bob's line in `.whisper/accounts`. If Alice and Bob already exchanged test messages, give your friend a fresh account name and use it on both account lines and in the connection command. Reassigning an account name can give its new owner access to earlier messages.
3. On the host, stop the local server and bind Whisper to the host's LAN or VPN address. Replace the example address with one your friend can reach.

   ```powershell
   $env:WHISPER_LISTEN = '192.168.1.25:2222'
   cargo run -- serve
   ```

4. Share the host address and the server fingerprint with your friend over a channel you already trust. The network and host firewall must allow TCP port 2222 from your friend. Connect as Alice with the host address in place of `127.0.0.1`. Your friend connects as Bob and compares the fingerprint before accepting it.

   ```powershell
   ssh -tt -o StrictHostKeyChecking=ask -o IdentitiesOnly=yes -i "$HOME/id_whisper" -p 2222 bob@192.168.1.25
   ```

## Controls and a quick test

| Key | Action |
| --- | --- |
| Enter | Send the draft |
| Left, Right, Home, End | Move within the draft |
| Backspace, Delete | Delete a character |
| Ctrl+U | Clear the draft |
| Page Up, Page Down | Scroll through messages |
| Ctrl+C or Ctrl+D | Leave the chat |

1. Start a draft in Alice's terminal, then send a message from Bob. Check that Alice's draft and cursor stay in place. Edit the draft and send it.
2. Exit Bob's session, then send a message from Alice. Restart Whisper and reconnect Bob. Check that the message appears once and in order.

Whisper shows the latest 200 messages in a conversation when you reconnect. The server stores messages in `.whisper/messages`. The host can read saved messages, so keep `.whisper` somewhere only the host account can access.

To make a backup, stop Whisper and copy `.whisper` to a private location. To restore it, place the copy in the project directory before starting Whisper.
