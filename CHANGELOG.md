# Changelog

## Unreleased

- Added a full-screen terminal dashboard with Host, Join, Settings, and Quit.
- Added guided setup for Wi-Fi or Ethernet, Tailscale, and router port forwarding. Hosts can share an invitation that guests paste into the Join panel.
- Added SSH key setup and saved defaults for the hosting port and the SSH key used to join.
- Added a full-screen chat over SSH with draft editing, scrollback, and terminal resize support.
- Added offline delivery and saved history. Reconnecting shows the latest 200 messages in the conversation, including after a server restart.
- Added direct server mode with `whisper serve` and a configurable listening address through `WHISPER_LISTEN`.
