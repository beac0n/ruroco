[![build](https://github.com/beac0n/ruroco/actions/workflows/rust.yml/badge.svg)](https://github.com/beac0n/ruroco/actions)
[![release](https://img.shields.io/github/v/release/beac0n/ruroco?style=flat&labelColor=1C2C2E&color=C96329&logo=GitHub&logoColor=white)](https://github.com/beac0n/ruroco/releases)
[![codecov](https://codecov.io/gh/beac0n/ruroco/graph/badge.svg?token=H7ABBHYYWT)](https://codecov.io/gh/beac0n/ruroco)

# ruroco - Run Remote Command

**Let a smart TV, an internet radio or a friend's computer reach your own server, and keep the port closed for the rest
of the internet.**

You host a media or music server in the cloud. Your notebook and phone can reach it through a VPN like
[WireGuard](https://www.wireguard.com/), but that does not work everywhere:

- your smart TV and your radio **can not** run a VPN client
- you are at a party at a friend's house and the music runs on their computer. You **do not want to** install WireGuard
  there and leave a key behind, just for one evening

So you would have to open the port to the whole world.

With ruroco the port stays closed. You tap a button on your phone, the phone sends an encrypted UDP packet, and your
server opens the port for that device or the network you are in only. When you are done, you close it again.

```text
  your home, or a friend's                               your server
┌──────────────────────┐                              ┌────────────────────────────┐
│ phone (ruroco app) ──┼── 1. "open_media" (UDP) ────►│ ruroco                     │
│                      │                              │   2. opens the firewall    │
│                      │                              │      for the given IP      │
│ TV, radio, computer ─┼── 3. normal connection ─────►│ media server, music server │
└──────────────────────┘                              └────────────────────────────┘
```

Nothing has to be installed on the TV, the radio or the computer. The ruroco server only answers if somebody sends a valid
packet, which takes your key, so a port scan does not find it.

## Table of Contents

- [What gets opened: IPv6 or IPv4](#what-gets-opened-ipv6-or-ipv4)
- [Examples](#examples)
  - [Smart TV and media server](#smart-tv-and-media-server)
  - [Internet radio and music server](#internet-radio-and-music-server)
  - [Party at a friend's house](#party-at-a-friends-house)
  - [Other commands](#other-commands)
- [What ruroco protects against, and what not](#what-ruroco-protects-against-and-what-not)
- [ruroco or WireGuard?](#ruroco-or-wireguard)
- [Installation](#installation)
  - [Server](#server)
  - [Client](#client)
  - [Client UI](#client-ui)
  - [Android](#android)
- [Server config](#server-config)
- [Client UI usage](#client-ui-usage)
- [Client usage](#client-usage)
  - [gen](#gen)
  - [send](#send)
  - [update](#update)
  - [reseed](#reseed)
  - [wizard](#wizard)
- [Server usage](#server-usage)
- [Commander usage](#commander-usage)
- [Upgrading from 0.15.x](#upgrading-from-015x)
- [Upgrading from 0.14.x](#upgrading-from-014x)
- [Troubleshooting](#troubleshooting)
- [Architecture](#architecture)

## What gets opened: IPv6 or IPv4

The firewall only sees IP addresses. Which devices get in depends on the protocol your TV or radio uses to connect:

|                    | IPv6                                                | IPv4                                           |
|--------------------|-----------------------------------------------------|------------------------------------------------|
| Address you open   | the address of the TV or radio                      | the public address of the router               |
| Who gets in        | **only that device**                                | **every device behind the router** (NAT)       |
| Where to find it   | network settings of the device, or your router      | not needed, the server sees it                 |
| `send` options     | `--permissive --ip <address of the device>`         | `-4`                                           |
| You can send from  | anywhere                                            | the network of the device                      |

Use IPv6 if you can, because it lets in a single device. Things to know:

- **IPv6 addresses can change**, for example when your provider assigns a new prefix or the device uses temporary
  addresses. If the device can not connect anymore, compare its address with the one you opened.
- **IPv4 is not always yours alone.** With DS-Lite or carrier-grade NAT your provider shares one public IPv4 address
  between several customers. In a hotel or a public Wi-Fi you share it with everyone there. They all get in too.
- **The device has to use the protocol you opened.** If your server has both an IPv4 and an IPv6 address, the device
  picks one. Open both, or give the media server a host name with only one of them.

- **Turn off a VPN that routes all your traffic** before you send without `--ip`. Otherwise you open the port for the
  address of the VPN instead of the network you are in. The client shows the address the server sees.

## Examples

The examples use `ufw` on the server. Block the ports of your services by default, and allow the UDP port ruroco listens
on:

```shell
sudo ufw default deny incoming
sudo ufw allow 80/udp
```

If you manage the server via SSH, allow that as well before you enable `ufw`. Ports published by Docker bypass `ufw`, so
bind such a container to `127.0.0.1` and put a reverse proxy in front of it.

### Smart TV and media server

Define the commands on the server. `$RUROCO_IP` is the address to open the port for:

```toml
# /etc/ruroco/commands.toml
[commands]
open_media = "ufw allow from $RUROCO_IP proto tcp to any port 8443"
close_media = "ufw delete allow from $RUROCO_IP proto tcp to any port 8443"
```

Open the port for the **IPv6 address of the TV** (replace the example address):

```shell
ruroco-client send --address host.domain:80 --key-file ~/.config/ruroco/user.key --command open_media \
  --permissive --ip 2001:db8::50
```

Or open it for **everything behind your home router**, using IPv4. Send this from your home network:

```shell
ruroco-client send --address host.domain:80 --key-file ~/.config/ruroco/user.key --command open_media -4
```

Now start the app on the TV. Send `close_media` with the same options when you are done. A stream that is already
running usually continues until it ends, because `ufw` keeps established connections.

In the app you create `open_media` and `close_media` once and then only tap them. An IPv6 address of the TV is stored
with the command, so update it when it changes.

### Internet radio and music server

A radio works the same way. Give it its own commands, so that it does not get access to anything else:

```toml
# /etc/ruroco/commands.toml
[commands]
open_music = "ufw allow from $RUROCO_IP proto tcp to any port 8000"
close_music = "ufw delete allow from $RUROCO_IP proto tcp to any port 8000"
```

```shell
ruroco-client send --address host.domain:80 --key-file ~/.config/ruroco/user.key --command open_music \
  --permissive --ip 2001:db8::60
```

Many radios only support plain HTTP. Then others on the network path can read what is transferred, including a password
in the URL, so do not use one there that you use elsewhere.

### Party at a friend's house

The music runs on your friend's computer and should come from your server. Connect your phone or notebook to their
Wi-Fi and open the port for the network you are in, with the `open_music` command from above:

```shell
ruroco-client send --address host.domain:80 --key-file ~/.config/ruroco/user.key --command open_music -4
```

Your friend opens the music server in the browser, without installing or configuring anything. Everyone in their network
can reach it until you close the port. If you forgot to do that before leaving, do it from anywhere. The address is
the one the client showed when you opened the port:

```shell
ruroco-client send --address host.domain:80 --key-file ~/.config/ruroco/user.key --command close_music \
  --permissive --ip 203.0.113.7
```

The same works for a hotel room, a holiday home or a computer at work, but see the notes on shared
[IPv4 addresses](#what-gets-opened-ipv6-or-ipv4).

### Other commands

A command can be anything the server is able to run, such as restarting a service or starting a backup:

```toml
# /etc/ruroco/commands.toml
[commands]
restart_media = "systemctl restart my-media-server"
backup = { cmd = "/usr/local/bin/backup.sh", timeout_sec = 600 }
```

The client only sends the name of a command. What it does is defined on the server and can not be changed by the client.

## What ruroco protects against, and what not

- **Port scans and attacks from the internet:** your services are not reachable until you open them. The ruroco server
  does not answer to invalid packets.
- **Forged packets:** packets are encrypted and authenticated with AES-256-GCM-SIV and a shared key. Without the key
  nobody can create a valid one.
- **Repeated and stolen packets:** the server accepts each packet only once, and asks the sender to prove that they have
  the key before it runs the command. A captured packet is useless without the key, even if you never reached the server.
- **A hacked ruroco server process:** it runs without privileges. A separate process, which is not reachable from the
  network, runs the commands and only accepts those defined in a file that only root can read.

What it does **not** do:

- **It does not replace a login.** It opens a port for an IP address, not for a person. Keep the password of your media
  server, and use HTTPS where the device supports it.
- **It does not encrypt the connection of the TV or radio.** It is not a tunnel.
- **It does not stop somebody who controls your connection while you send,** like a manipulated router or a provider. They
  can forward all packets through their own address, and the port is opened for that one. The client notices this if it
  has a public IPv6 address and uses it (`-6`), but not behind an IPv4 router. With `--ip` you decide yourself for which
  address the port is opened.
- **It does not protect a stolen key.** Whoever has the key can open the port for any public address.

See [SECURITY.md](SECURITY.md) for the full threat model and for how to rotate and revoke keys.

## ruroco or WireGuard?

**For your own devices that can run WireGuard, use WireGuard.** It is far better audited, also does not answer to
strangers, encrypts all traffic and ties access to a key instead of an IP address.

ruroco is for the cases where you can not or do not want to hand out a WireGuard key and config:

- **The device has no VPN client**, like TVs, radios, consoles, streaming sticks and other IoT devices.
- **The device is not yours**, like the computer of a friend. With WireGuard you would have to install it, create a key
  and config for that computer, and remove it again on your server. With ruroco nothing is installed and no key leaves
  your phone.
- **It is only for a short time.** You open one port for the network you are in and close it when you leave.

ruroco also gives access to less: only the ports your command opens, while a WireGuard peer can reach everything you
route and allow through the tunnel.

Both work well side by side: WireGuard for your phone and notebook, ruroco for everything else.

A router that connects your whole home network through WireGuard also solves this, if yours supports it.

Do not put ruroco in front of WireGuard. WireGuard is already silent, so you would only add another program that has to
handle packets from the internet.

## Installation

You need the server part on the machine that hosts your services, and a client on your phone or computer. Download
binaries from the [releases page](https://github.com/beac0n/ruroco/releases) or build them yourself with
`make release`. The Linux binaries are then in `target/x86_64-unknown-linux-gnu/release/`.

### Server

#### Pre-built

```shell
mkdir -p ~/.local/bin
curl -Ls "$(curl -s https://api.github.com/repos/beac0n/ruroco/releases/latest | grep -oE 'https://[^"]*/client-v[0-9]+\.[0-9]+\.[0-9]+-x86_64-linux')" -o ~/.local/bin/ruroco-client
chmod +x ~/.local/bin/ruroco-client
~/.local/bin/ruroco-client update --force
sudo ~/.local/bin/ruroco-client wizard
```

The wizard installs the server binaries, the systemd services and example configs. It does not start the server until
there is a key. Continue with [Server config](#server-config).

#### Arch Linux (AUR)

```shell
yay -S ruroco-server
```

#### Self-build

`make install_server` builds the project, copies the client to `~/.local/bin/` and the server binaries to
`/usr/local/bin/`, and runs the wizard.

### Client

#### Pre-built

```shell
mkdir -p ~/.local/bin
curl -Ls "$(curl -s https://api.github.com/repos/beac0n/ruroco/releases/latest | grep -oE 'https://[^"]*/client-v[0-9]+\.[0-9]+\.[0-9]+-x86_64-linux')" -o ~/.local/bin/ruroco-client
chmod +x ~/.local/bin/ruroco-client
~/.local/bin/ruroco-client update --force
```

This also installs the client UI as `~/.local/bin/ruroco-client-ui`.

#### Arch Linux (AUR)

```shell
yay -S ruroco-client
```

#### Self-build

`make install_client` builds the project and copies `ruroco-client` and `ruroco-client-ui` to `~/.local/bin/`.

### Client UI

Included in the pre-built client and in `make install_client`. On Arch Linux it is a separate package:

```shell
yay -S ruroco-client-ui
```

### Android

Install the `.apk` file from the [releases page](https://github.com/beac0n/ruroco/releases). To build it yourself, run
`make release_android`, see `nix/android.nix` and `scripts/release_android.sh`.

## Server config

1. create a key on the client. Use a separate key for every client:

   ```shell
   mkdir -p ~/.config/ruroco
   (umask 077 && ruroco-client gen > ~/.config/ruroco/user.key)
   ```

2. copy it to `/etc/ruroco/user.key` on the server. The server loads every `*.key` file there and has to be able to read
   them, otherwise it does not start:

   ```shell
   sudo chown root:ruroco /etc/ruroco/user.key
   sudo chmod 640 /etc/ruroco/user.key
   ```

3. set `ips` in `/etc/ruroco/config.toml` to the public IPv4 and IPv6 addresses of your server, see
   [config.toml](config/config.toml) for all options. Owner and mode are the same as for the key
4. add your commands to `/etc/ruroco/commands.toml`, see [commands.toml](config/commands.toml). It must belong to root
   and have mode `0600`, so that the server process, which is reachable from the internet, cannot read it
5. restart the services

   ```shell
   sudo systemctl restart ruroco-commander.service ruroco.service
   ```

6. send a command from the client and look at the log on the server

   ```shell
   journalctl -u ruroco.service -u ruroco-commander.service -f
   ```

The commander does not run commands for private addresses like `192.168.0.10`, unless you set
`allow_non_routable_ips = true` in `config.toml`. You only need that if the server is in the same network as the client.

## Client UI usage

```shell
ruroco-client-ui
```

The Android app has the same UI. Enter the key or generate a new one, then create your commands with the address of your
server, the command name and the IP to open the port for. For the IPv6 address of a TV or radio, also tick "source IP
doesn't have to match provided IP".

## Client usage

```text
Usage: ruroco-client <COMMAND>

Commands:
  gen     Generate a shared AES key (base64 with embedded key id)
  send    Send a command to a specific address
  update  Update the client binary
  wizard  Run the wizard to set up the server side
  reseed  Reseed the replay-protection counter to the current timestamp
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help     Print help
  -V, --version  Print version
```

### gen

Creates a shared key. The output contains the key and its id, encoded as base64.

```text
Generate a shared AES key (base64 with embedded key id)

Usage: ruroco-client gen

Options:
  -h, --help  Print help
```

### send

```text
Send a command to a specific address

Usage: ruroco-client send [OPTIONS] --address <ADDRESS> --key-file <KEY_FILE>

Options:
  -a, --address <ADDRESS>    Address to send the command to
  -k, --key-file <KEY_FILE>  Path to a file containing the base64 key with id (output of `ruroco-client gen` or the UI). The key itself is never accepted directly (CLI arg or otherwise): that would leak it via `ps`, shell history, or in-memory copies outliving their need
  -c, --command <COMMAND>    Command to send [default: default]
  -e, --permissive           Allow permissive IP validation - source IP does not have to match provided IP
  -i, --ip <IP>              Optional IP address from which the command was sent. Must be a single IPv4 or IPv6 address (no CIDR/prefix notation - the wire format has no room for a prefix length), and not an unspecified (0.0.0.0, ::) or multicast address, since neither can be a source. To use your current IPv6 address automatically, use -6ei $(curl -s6 https://api64.ipify.org)
  -4, --ipv4                 Connect via IPv4
  -6, --ipv6                 Connect via IPv6
  -h, --help                 Print help
```

- no `--ip`: the server uses the address it sees. The client prints it
- `--ip` with `--permissive`: the server uses the given address. Use this to open a port for another device
- `--ip` alone: the server uses the given address, but only if the packet comes from it

`send` waits up to 10 seconds for the result and fails if

- the server does not answer
- the command failed, took too long or does not exist, or the server does not allow the IP address. The log of
  `ruroco-commander` on the server has the details
- you did not use `--ip` and the server sees another address than the public IPv6 address of this device. Somebody may be
  relaying your packets then. The command is not executed

If the command takes longer than 10 seconds, `send` succeeds and tells you that the command may still be running.

The key is always read from a file, so that it does not show up in `ps` or your shell history. If you store it in a
keyring, write it to a temporary file first:

```shell
secret-tool store --label="ruroco" token ruroco
(umask 077 && secret-tool lookup token ruroco > "/run/user/$(id -u)/ruroco.key")
ruroco-client send -a host.domain:80 -k "/run/user/$(id -u)/ruroco.key" -c open_media
```

### update

```text
Update the client binary

Usage: ruroco-client update [OPTIONS]

Options:
  -f, --force                Reinstall even if the version is already installed
  -v, --version <VERSION>    Version to install, defaults to the latest. Needed to go back to an older one
  -b, --bin-path <BIN_PATH>  Path where binaries are saved
  -s, --server               Update for server side
  -h, --help                 Print help
```

Without `--version` it installs the latest release, but never an older one than you have. Every release contains a signed
list with the checksums of its files. If the signature, the version or a checksum is wrong, the update aborts and the
existing binaries stay untouched. Releases before `v0.16.0` do not have this list. They can only be installed with
`--version`, and only their binaries are verified. Releases before `v0.14.0` are not signed and can not be installed.

### reseed

```text
Reseed the replay-protection counter to the current timestamp

Usage: ruroco-client reseed

Options:
  -h, --help  Print help
```

Use this if the counter file is lost or corrupted, or if the server rejects your packets because of an old counter. In
the UI it is the **Reseed Counter** button on the dashboard.

### wizard

Installs or updates the server side. Run it as root. Existing config files are kept.

```text
Run the wizard to set up the server side

Usage: ruroco-client wizard

Options:
  -h, --help  Print help
```

## Server usage

Started by systemd as `ruroco.service`.

```text
Usage: ruroco-server [OPTIONS]

Options:
  -c, --config <CONFIG>  [default: /etc/ruroco/config.toml]
  -h, --help             Print help
  -V, --version          Print version
```

## Commander usage

Started by systemd as `ruroco-commander.service`.

```text
The commander reads two files: the shared `config.toml` and its own `commands.toml`. Both paths are configurable so the command set can be relocated independently of the server config

Usage: ruroco-commander [OPTIONS]

Options:
  -c, --config <CONFIG>      [default: /etc/ruroco/config.toml]
      --commands <COMMANDS>  [default: /etc/ruroco/commands.toml]
  -h, --help                 Print help
  -V, --version              Print version
```

## Upgrading from 0.15.x

0.16.0 is not compatible with 0.15.x. Update the server and all clients (including Android) together. Keys and config
files stay valid.

1. on every client, run `ruroco-client update` and remove `--send-delay-ms` from your scripts
2. on the server, run

   ```shell
   sudo ~/.local/bin/ruroco-client update
   sudo ~/.local/bin/ruroco-client update --server
   sudo systemctl restart ruroco-commander.service ruroco.service
   ```

The server now replies to clients. If you block outgoing UDP packets on the server, allow replies from port 80.

## Upgrading from 0.14.x

0.15.0 and newer are not compatible with 0.14.x, see the [changelog](CHANGELOG.md) for all breaking changes. Update the
server and all clients (including Android) together. Existing keys stay valid.

On every client, run `ruroco-client update` and replace `send --key <KEY>` with `send --key-file <PATH>` in your scripts.

On the server:

1. update the client, back up the config and run the new wizard, which installs the new binaries and systemd units. It
   keeps your `config.toml`, so the server does not work until you finish the next steps

   ```shell
   ruroco-client update
   sudo cp -a /etc/ruroco /root/ruroco-backup
   sudo ~/.local/bin/ruroco-client wizard
   ```

2. move the `[commands]` section from `/etc/ruroco/config.toml` to `/etc/ruroco/commands.toml`, replacing the examples the
   wizard put there. Commands that run longer than 30 seconds need a `timeout_sec`
3. remove `ntp` from `/etc/ruroco/config.toml` and add

   ```toml
   blocklist_dir = "/var/lib/ruroco"
   socket_dir = "/run/ruroco"
   # only if clients connect from private IPs, e.g. in a LAN
   # allow_non_routable_ips = true
   ```

4. remove the old state and restart. Dropping the old blocklist is safe, since 0.15.0 rejects all packets sent by 0.14.x

   ```shell
   sudo rm -f /etc/ruroco/blocklist.msgpck /etc/ruroco/ruroco.socket
   sudo systemctl reset-failed ruroco.service ruroco-commander.service
   sudo systemctl restart ruroco-commander.service ruroco.socket ruroco.service
   ```

## Troubleshooting

### the TV or radio can not connect

1. if the client says "no reply", check the log of the server:
   `journalctl -u ruroco.service -u ruroco-commander.service`. If your packet does not show up,
   check that UDP port 80 is open and that the address in `--address` is correct
2. check with `sudo ufw status` for which address the port was opened
3. compare it with the address the device uses, see [What gets opened: IPv6 or IPv4](#what-gets-opened-ipv6-or-ipv4)

### server rejects packets from one client

Each client must have its own unique key. If two clients share the same key, they each maintain an
independent local counter, but the server tracks only one counter per key. Whichever client sends
a packet last advances the server's counter. The other client's counter now lags behind, and the
server will reject all its future packets as replays.

To fix this:

1. Generate a new key for each client with `ruroco-client gen` (or the **Generate** button in the UI)
2. Copy the new key to the server config dir alongside the existing key
3. Use the new key when calling `ruroco-client send`

If you intentionally share a key (not recommended) and the counter falls out of sync, you can
recover without generating a new key by running:

```shell
ruroco-client reseed
```

This resets the local counter to the current nanosecond timestamp, which will be higher than any
value the server has seen and allows packets to be accepted again. The UI equivalent is the
**Reseed Counter** button on the dashboard.

## Architecture

- `ruroco-client` and `ruroco-client-ui` run on your phone or computer and send the packets
- `ruroco-server` runs on your server and is reachable from the internet. It has minimal rights, and only decrypts and
  checks packets
- `ruroco-commander` runs on the same machine as root, is not reachable from the internet, and runs the commands

<!-- created with https://asciiflow.com/#/ -->

```text
┌────────────────┐ ┌────────────────┐
│                │ │                │
│   ┌────────┐   │ │ ┌────────────┐ │
│   │ Client ├───┼─┤►│   Server   │ │
│   └────────┘   │ │ └─────┬──────┘ │
│                │ │       │        │
│                │ │ ┌─────▼──────┐ │
│                │ │ │  Commander │ │
│                │ │ └────────────┘ │
│   Local Host   │ │   Remote Host  │
└────────────────┘ └────────────────┘
```

When you send a command, this happens:

1. the client encrypts the hash of the command name, a counter, the address of the server and the optional `--ip` with
   the shared key and sends them to the server in a 94-byte UDP packet
2. the server decrypts and checks the packet. If something is wrong, it only logs an error and does not answer
3. if the packet is valid, the server replies with an encrypted random number. Only somebody with the key can read it and
   send it back
4. if the number comes back from the same address, the server passes the hash and the IP to the commander over a Unix
   socket
5. the commander runs the command with that hash, with `$RUROCO_IP` set, and tells the server whether it was successful
6. the client asks the server for the result until it gets one, for up to 10 seconds

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Server
    participant K as Commander
    C->>S: request (command hash, counter, IPs)
    S->>S: decrypt and check
    Note over S: invalid: log an error, no reply
    S->>C: challenge (random number, IP of the client)
    C->>S: answer (random number)
    S->>S: same address, same number, within 5 seconds?
    S->>K: command hash and IP
    S->>C: accepted
    K->>K: run the command
    K->>S: result
    C->>S: answer again
    S->>C: result
```

More details are in [docs](docs/src/introduction.md).
