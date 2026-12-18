> **Made by AI with a human in the loop.** The code was written by Claude. I decided what to build and tested it by using it, but has not reviewed the Rust code line by line. Read it (I mean ask your agent) before you trust it with anything important.

# orcha

One terminal list of every Claude Code session, on every [Rex](https://www.superlogical.com/rex) host.

Close a Claude session and forget where it was? `orcha` finds it again. It lists sessions from your machine and your remote Rex hosts in one place, whether you started them by hand or from a script, and reopens them in a Rex tab. No web UI, no tmux. It is a single Rust binary with a ripgrep search engine built in.

## Features

- One list for local and remote sessions, with live status
- Open a session in a Rex tab, or focus its tab if it is already open
- Full-text search across all conversations on all hosts (`ripgrep` engine)
- Preview pane with the conversation
- Live pane tail for running sessions
- Rename (optionally written into Claude's own title), pin, sort, group by directory
- Shell commands: `orcha ls`, `find`, `grep`, `open`, `last`, `here`, `watch`

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/sahiljhawar/orcha/main/install.sh | bash
```

This downloads the latest release for your machine (macOS arm64, Linux x86_64 or Linux arm64), verifies its checksum, installs it to `~/.local/bin/orcha`, and sets up shell completion. It adds a marked block to your `~/.zshrc` or `~/.bashrc` (`~/.bash_profile` on macOS) that puts `~/.local/bin` on your `PATH` if needed and loads the completion. Open a new terminal afterwards. fish needs no edit, its completion file is installed for you.

Options (environment variables): `PREFIX` for another install folder, `ORCHA_VERSION=v0.0.1` for a specific release, `ORCHA_NO_RC=1` to leave your shell startup files alone.

Or build from source:

```sh
git clone https://github.com/sahiljhawar/orcha
cd orcha
./build.sh                # builds for this machine, installs it and sets up completion
```

On macOS the script also builds the Linux x86_64 binary and embeds it, so `orcha deploy` works. It uses the same installer, so `PREFIX` and `ORCHA_NO_RC` apply here too.

To install it on your remote hosts (Linux x86_64 only):

```sh
orcha deploy              # all Rex hosts
orcha deploy HOST ...     # chosen Rex hosts
```

## Usage

```sh
orcha                     # open the picker
orcha ls [-n N] [--host H] [--live] [--refresh]
orcha find TEXT           # titles, prompts and directories
orcha grep TEXT           # inside conversations, on every host
orcha preview ID
orcha open ID [--force]
orcha last                # most recent session on any host
orcha here                # most recent session in this directory
orcha watch                # print a line and ring the bell when a session waits for you
orcha completion SHELL    # print a completion script: bash, zsh or fish
```

`ID` is any unique prefix of a session id.

Keys in the picker: `enter` open, `/` filter, `s` search text, `v` preview, `n` rename, `p` pin, `t` sort, `-` flip, `d` group, `c` fold, `y` copy id, `Y` copy resume command, `q` quit.

## How it works

Sessions come from `~/.claude/projects` (transcripts) and `~/.claude/sessions` (live registry). Remote hosts run the same binary over ssh. Names and pins live in `~/.local/share/orcha`.

## License

MIT, see [LICENSE](LICENSE).
