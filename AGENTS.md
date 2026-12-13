# AGENTS.md

## Whisper

Whisper is a Rust messaging server with a terminal user interface over SSH. The first release is for private one-to-one conversations between people. The intended experience is that a host invites a friend, the friend connects with an ordinary SSH client, and both can return after disconnecting to read what they missed. The proposed design assumes one server whose operator can read stored messages. SSH protects the connection between each client and the host.

### Current implementation

As reviewed on 2026-12-09, the server in `src/main.rs` uses russh and Tokio and listens on `127.0.0.1:2222`. It generates a host key at startup and accepts the username supplied by the client without authentication. Each shell buffers its own unfinished line. Completed lines are formatted on send and broadcast to every other subscribed shell. Connection and channel IDs identify shells for the duration of a connection. Messages have no recipient or saved history.

The test `ssh_shells_exchange_complete_lines` covers two SSH clients exchanging lines, including a reply arriving while one client's line is incomplete. It checks the resulting bytes. Terminal display, cursor behavior, and private delivery need separate checks.

### Proposed architecture

Keep the first release in one Rust program. Give each part a clear responsibility:

- The SSH session authenticates the user, accepts input, and owns the visible conversation, draft, cursor, and scroll position.
- Shared chat logic accepts a message body and recipient, takes the sender from the authenticated session, and decides who may receive or read the message. Use stable account identities so reconnecting or changing a display name preserves the conversation.
- Keep sender, recipient, and body separate. Format the username and message for display at the terminal. Additional metadata can be added when a feature needs it. Contact trust labels are outside the current plan.
- Track active sessions by account. Deliver updates through bounded per-session queues so a slow terminal cannot stall other conversations.
- Add SQLite for persistent messages and history. Once storage exists, save a message before confirming it as sent. If saving fails, keep the draft and show the error. Use a saved message ID to join recent history and live updates without omissions or duplicates.

### Milestones and checks

1. **Local live chat.** The current prototype implements line exchange. Try it in two ordinary SSH terminals. Start a draft, receive a reply, and finish typing. Check both the message received and what happens to the visible draft and cursor.
2. **Private delivery. Do this next.** Map invited account names to SSH public keys in a small local configuration and persist the server's own host key. Start with Alice and Bob configured as conversation partners. Replace the shared broadcast with delivery to the recipient's active sessions. Until history exists, tell the sender when the recipient is offline. Verify that Alice and Bob can exchange messages, a signed-in third account receives none of them, and Bob's key cannot sign in as Alice.
3. **Offline messages and history.** Save the sender, recipient, text, server time, and message order in SQLite. Send while Bob is offline, restart the server, and reconnect. Bob should see the message once in the correct order. Check that a third account cannot read the saved conversation and that a message sent during reconnect appears once.
4. **Use it from two machines.** Make the listening address configurable and document how to add a friend's public key and connect. Try this with a friend and verify that a server restart preserves both the host identity and the conversation.
5. **Finish the first release.** Complete message editing, scrollback, resizing, help, and clean exit. Use Whisper for a few days. Have another person set up a fresh server from the instructions, invite a friend, and restore a conversation from a backup.

### Future agent messaging

Keep sending a message independent of drawing the terminal. Later, a program on another machine, such as a Codex integration, could send a message under its own account through the same chat logic. Human-to-human messaging is the first release. Agent commands and integration details can wait until that works.
