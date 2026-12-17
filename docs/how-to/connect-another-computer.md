---
title: Connect another computer
kind: how-to
summary: Run the pult-syncd sync server and connect each of your computers to it from Settings.
covers:
  - server/main.go
---

# Connect another computer

Do this when you want your Claude Code sessions, their code and your project list on more than one computer. How sync
works is explained in [Sync between computers](../explanation/sync.md).

## Before you start

- A Linux or macOS server you control, reachable over HTTPS from every computer, for example at
  `https://sync.example.com`.
- Go 1.25 or newer to build the server.
- A reverse proxy with a TLS certificate in front of the server. `pult-syncd` speaks plain HTTP and, by default,
  listens only on `127.0.0.1:8647`.
- Optional: a Telegram bot token and your chat id, so connection codes are sent to you. Without them the server writes
  codes to its log.

## Steps

### Run the server

1. Build the server from the repository's `server` folder:

   ```sh
   cd server
   CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -ldflags="-s -w" -o pult-syncd .
   ```

   Set `GOOS` and `GOARCH` for your server. Add `-X main.version=<version>` to `-ldflags` to give the build a version;
   without it the version is `dev`.

2. Copy `pult-syncd` to the server and choose its settings. It reads these environment variables:

   | Variable | Default | Meaning |
   |----------|---------|---------|
   | `LISTEN` | `127.0.0.1:8647` | Address and port to listen on (plain HTTP) |
   | `DATA_DIR` | `./data` | Folder for everything the server stores |
   | `SERVER_NAME` | `pult-sync` | Name the computers show for this server |
   | `MIN_FREE_MB` | `1500` | Below this much free disk space, new data is refused |
   | `TELEGRAM_BOT_TOKEN` | empty | Bot that sends connection codes and notices |
   | `TELEGRAM_CHAT_ID` | empty | Chat the bot writes to |

   Keep the Telegram values in a file only the service user can read.

3. Start the server with those variables, for example as a systemd service. Without a subcommand it serves requests;
   the log shows the address, the data folder and how many files and devices it has.

4. Point the reverse proxy at it. Forward these paths of `https://sync.example.com` to the server:

   - `/.well-known/pult-sync` — the service description Pult looks for;
   - `/sync/v1/` — everything else.

5. Check that the description answers:

   ```sh
   curl https://sync.example.com/.well-known/pult-sync
   ```

   The answer is JSON with `"service": "pult-sync"`, the server name and `"pairing": "telegram"` or `"console"`.

### Connect a computer

1. Open Pult on the computer and press ⌘, to open Settings.
2. Open **Sync**.
3. Type the server address in **Server address**: `sync.example.com` or `https://sync.example.com`. Without a scheme
   Pult uses `https://`.
4. Click **Get code**. The server makes an eight-digit code, valid for 10 minutes. It arrives in Telegram, or appears
   in the server log as `notice: Pult: “<computer>” is connecting. Code: …`.
5. Type the code in **Connection code**. A complete code is sent by itself.
6. Repeat on each computer.

Pult installs its Claude Code hooks and sends everything at once. On the next computers, projects and sessions arrive
within a minute.

### Connect without a code

On the server you can make a key directly and use it from the command line:

1. On the server, with the same `DATA_DIR`, run:

   ```sh
   pult-syncd pair "Work laptop"
   ```

   It prints the device id and a `token` line. The token is shown once.
2. On the computer, run:

   ```sh
   pult sync connect https://sync.example.com --token <key>
   ```

The running server picks up the new device without a restart.

## Check the result

- Settings → Sync shows the server, **Status** "All sent · …", **This computer** and **On the server** with the space
  used and free.
- `pult sync status` prints the same from a terminal.
- On the server, `pult-syncd devices` lists each computer with its id, name, platform and when it was last seen.

## Server commands

| Command | What it does |
|---------|--------------|
| `pult-syncd` | Serve requests |
| `pult-syncd pair <name>` | Add a device and print its key once |
| `pult-syncd devices` | List devices: id, name, platform, last seen |
| `pult-syncd publish <dmg> <version> [notes.txt]` | Copy an installer into `DATA_DIR/updates` and make it the latest; keeps the three newest |
| `pult-syncd version` | Print the server version |

`publish` takes a version of two to four dot-separated numbers and a notes file with one line per item.

## If it does not work

| Message | Cause and fix |
|---------|---------------|
| "Couldn't reach the server. Check the address and your network connection." | The address is wrong, or the proxy does not forward `/.well-known/pult-sync` |
| "There's no sync server at this address. Check the address." | Something answered, but not `pult-syncd` |
| "The server is newer than this Pult. Update Pult." | The server speaks a newer protocol |
| "That code didn't work. Enter it again." | A wrong code. After five wrong tries the code stops working |
| "The code has expired. Click Cancel and get a new one." | More than 10 minutes passed |
| "Too many attempts. Wait ten minutes." | More than five codes were requested in 10 minutes |
| "Too many wrong codes. New computers can be connected again in 24 hours." | 20 wrong codes in a day close pairing for a day; connected computers keep working |
| "The server doesn't recognize this computer. Disconnect it and connect again." | Its device was removed from the server |
| "The server is out of space." | Free space fell below `MIN_FREE_MB` |

To disconnect a computer, use **Disconnect…** in Settings → Sync or `pult sync disconnect`. The server forgets its key;
the data on the server stays.
