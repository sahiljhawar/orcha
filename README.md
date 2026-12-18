> **Made by AI with a human in the loop.** The code was written by Claude (Anthropic) and directed, tested and reviewed by a human.

# orcha

One terminal list of every Claude Code session, on every Rex host.

Close a Claude session and forget where it was? `orcha` finds it again. It lists sessions from your machine and your remote Rex hosts in one place, whether you started them by hand or from a script, and reopens them in a Rex tab. No web UI, no tmux. It is a single Rust binary with a ripgrep search engine built in.

## Features

- One list for local and remote sessions, with live status
- Open a session in a Rex tab, or focus its tab if it is already open
- Full-text search across all conversations on all hosts (`ripgrep` engine)
- Preview pane with the conversation
- Live pane tail for running sessions, and a bell when one waits for input
- Rename (optionally written into Claude's own title), pin, sort, group by directory
- Shell commands: `orcha ls`, `find`, `grep`, `open`, `last`, `here`, `watch`

## Install

Download a binary from the releases page, or build it:

```sh
./build.sh                # builds for this machine and links it to ~/.local/bin/orcha
```

On macOS the script also builds the Linux x86_64 binary and embeds it, so `orcha deploy` works. Set `PREFIX` to install somewhere other than `~/.local/bin`, and make sure that folder is on your `PATH`.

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
orcha watch [--notify]    # alert when a session waits for you
```

Keys in the picker: `enter` open, `/` filter, `s` search text, `v` preview, `n` rename, `p` pin, `t` sort, `-` flip, `d` group, `c` fold, `y` copy id, `Y` copy resume command, `q` quit.

## How it works

Sessions come from `~/.claude/projects` (transcripts) and `~/.claude/sessions` (live registry). Remote hosts run the same binary over ssh. Names and pins live in `~/.local/share/orcha`.

## Versioning

[Semantic Versioning](https://semver.org). A release is a git tag `vMAJOR.MINOR.PATCH` that matches the version in `Cargo.toml`.

## License

MIT, see [LICENSE](LICENSE).
