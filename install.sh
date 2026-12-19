#!/bin/sh
# Installs orcha and its shell completions.
#
#   curl -fsSL https://raw.githubusercontent.com/sahiljhawar/orcha/main/install.sh | bash
#
# Environment:
#   PREFIX          where to put the binary (default ~/.local/bin)
#   ORCHA_VERSION   a release tag such as v0.0.1 (default: the latest release)
#   ORCHA_REPO      GitHub owner/name (default sahiljhawar/orcha)
#   ORCHA_LOCAL     path to a built binary: link it instead of downloading (used by build.sh)
#   ORCHA_NO_RC     set to 1 to leave your shell startup files alone
#   ORCHA_DEPLOY    set to 1 to also install orcha on your Rex hosts (runs `orcha deploy`)
set -eu

REPO="${ORCHA_REPO:-sahiljhawar/orcha}"
BIN_DIR="${PREFIX:-$HOME/.local/bin}"
BASE="${ORCHA_BASE_URL:-https://github.com/$REPO/releases}"

say() { printf '%s\n' "$*"; }
die() { printf 'orcha install: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

mkdir -p "$BIN_DIR"

if [ -n "${ORCHA_LOCAL:-}" ]; then
    # Developer install: point the command at the binary that was just built.
    ln -sfn "$ORCHA_LOCAL" "$BIN_DIR/orcha"
else
    have curl || die "curl is required"
    have tar || die "tar is required"

    case "$(uname -s)-$(uname -m)" in
        Darwin-arm64) ASSET=orcha-macos-arm64 ;;
        Linux-x86_64) ASSET=orcha-linux-x86_64 ;;
        Linux-aarch64 | Linux-arm64) ASSET=orcha-linux-aarch64 ;;
        *) die "no prebuilt binary for $(uname -s) $(uname -m). Build from source: ./build.sh" ;;
    esac

    TAG="${ORCHA_VERSION:-}"
    if [ -z "$TAG" ]; then
        # /releases/latest redirects to /releases/tag/<tag>
        TAG=$(curl -fsSL -o /dev/null -w '%{url_effective}' "$BASE/latest" | sed 's|.*/||') || true
        case "$TAG" in v[0-9]*) ;; *) die "could not find the latest release of $REPO (has one been published?)" ;; esac
    fi

    TMP=$(mktemp -d)
    trap 'rm -rf "$TMP"' EXIT
    FILE="$ASSET-$TAG.tar.gz"
    say "Downloading orcha $TAG for $ASSET"
    curl -fsSL "$BASE/download/$TAG/$FILE" -o "$TMP/$FILE" || die "download failed: $BASE/download/$TAG/$FILE"

    # Verify the checksum when the release has one.
    if curl -fsSL "$BASE/download/$TAG/SHA256SUMS" -o "$TMP/SHA256SUMS" 2>/dev/null; then
        want=$(grep " $FILE\$" "$TMP/SHA256SUMS" | awk '{print $1}')
        if have sha256sum; then got=$(sha256sum "$TMP/$FILE" | awk '{print $1}')
        elif have shasum; then got=$(shasum -a 256 "$TMP/$FILE" | awk '{print $1}')
        else got=""; fi
        if [ -n "$want" ] && [ -n "$got" ] && [ "$want" != "$got" ]; then
            die "checksum mismatch for $FILE"
        fi
    fi

    tar -xzf "$TMP/$FILE" -C "$TMP"
    chmod +x "$TMP/orcha"
    # A new file (not an overwrite) keeps macOS from killing a binary with a stale signature.
    rm -f "$BIN_DIR/orcha"
    mv "$TMP/orcha" "$BIN_DIR/orcha"
    if [ "$(uname -s)" = Darwin ]; then
        codesign --force --sign - "$BIN_DIR/orcha" >/dev/null 2>&1 || true
    fi
fi

ORCHA="$BIN_DIR/orcha"
say "Installed $("$ORCHA" x-version 2>/dev/null || echo orcha) to $ORCHA"

# Shell completion, switched on in the startup file of each shell you use. The
# block is marked so a second install does not add it again, and it also puts
# the install folder on PATH when it is missing. Set ORCHA_NO_RC=1 to skip this.
START="# >>> orcha >>>"
END="# <<< orcha <<<"
CHANGED=""
ALREADY=""
FISH=""

add_block() { # file, shell
    f="$1"
    if [ -f "$f" ] && grep -qF "$START" "$f"; then ALREADY="$ALREADY $f"; return 0; fi
    {
        printf '\n%s\n' "$START"
        case ":$PATH:" in
            *":$BIN_DIR:"*) ;;
            *) printf 'case ":$PATH:" in *":%s:"*) ;; *) export PATH="%s:$PATH" ;; esac\n' "$BIN_DIR" "$BIN_DIR" ;;
        esac
        if [ "$2" = zsh ]; then
            printf '(( $+functions[compdef] )) || { autoload -Uz compinit; compinit; }\n'
        fi
        printf 'command -v orcha >/dev/null 2>&1 && eval "$(orcha completion %s)"\n' "$2"
        printf '%s\n' "$END"
    } >>"$f"
    CHANGED="$CHANGED $f"
}

uses() { # shell name: it is your login shell, or it already has a startup file
    case "${SHELL:-}" in */"$1") return 0 ;; esac
    shift
    for f in "$@"; do [ -f "$f" ] && return 0; done
    return 1
}

if [ -z "${ORCHA_NO_RC:-}" ]; then
    if uses zsh "$HOME/.zshrc"; then add_block "$HOME/.zshrc" zsh; fi
    if uses bash "$HOME/.bashrc" "$HOME/.bash_profile"; then
        # macOS terminals start login shells, which read .bash_profile, not .bashrc.
        if [ "$(uname -s)" = Darwin ] && { [ -f "$HOME/.bash_profile" ] || [ ! -f "$HOME/.bashrc" ]; }; then
            add_block "$HOME/.bash_profile" bash
        else
            add_block "$HOME/.bashrc" bash
        fi
    fi
    # fish loads completion files from this folder by itself.
    if have fish; then
        FISHDIR="${XDG_CONFIG_HOME:-$HOME/.config}/fish/completions"
        mkdir -p "$FISHDIR"
        "$ORCHA" completion fish >"$FISHDIR/orcha.fish"
        FISH="$FISHDIR/orcha.fish"
    fi
fi

# Rex: two actions with key bindings, the full picker in a new tab and a quick
# switcher in the command palette. An older orcha block is replaced, and the
# config is only changed if Rex accepts the result.
LUA="${REX_CONFIG:-${XDG_CONFIG_HOME:-$HOME/.config}/rex/init.lua}"
REXKEY=""
if [ -z "${ORCHA_NO_RC:-}" ] && have rex; then
    mkdir -p "$(dirname "$LUA")"
    TRY=$(mktemp)
    # Everything outside an earlier orcha block, without trailing blank lines.
    if [ -f "$LUA" ]; then
        awk '/^-- >>> orcha >>>/{skip=1} !skip{ if ($0=="") blank++; else { while (blank>0) { print ""; blank-- } print } } /^-- <<< orcha <<</{skip=0}' "$LUA" >"$TRY"
    fi
    # The Rex server's own PATH may not have rex or orcha on it.
    LUAPATH="$(dirname "$(command -v rex)"):$BIN_DIR:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
    cat >>"$TRY" <<EOF

-- >>> orcha >>>
local orcha = "$ORCHA"
local orcha_path = "$LUAPATH"

rex.action{
  name  = "orcha_picker",
  title = "Orcha: open the picker",
  run   = function(ctx, args)
    rex.session.new_window{ layout = rex.layout.block{
      flavor = "com.superlogical.terminal.shell",
      options = { command = { os.getenv("SHELL") or "/bin/sh", "-lic", 'exec "$ORCHA"' } },
    } }
  end,
}

rex.action{
  name  = "orcha_switch",
  title = "Orcha: switch to a Claude session",
  args  = { id = "string?" },
  run   = function(ctx, args)
    local env = { PATH = orcha_path, REX_SESSION = ctx.session_id, REX_BLOCK = ctx.block_id }
    local id = args.id
    if not id then
      local r = rex.exec({ orcha, "ls", "--json", "-n", "200" }, { env = env, timeout = 15 })
      local items = r and r.ok and rex.json.decode(r.stdout)
      if not items then
        rex.log("orcha_switch: could not list sessions: " .. (r and r.stderr or "orcha did not start"))
        return "orcha could not list sessions"
      end
      id = rex.ui.pick{ title = "Claude sessions", placeholder = "type to filter", items = items }
      if not id then return end
    end
    local r = rex.exec({ orcha, "open", id }, { env = env, timeout = 25 })
    local out = r and (r.stdout .. r.stderr) or "orcha did not start"
    rex.log("orcha_switch: " .. out)
    return out
  end,
}

rex.bind("cmd+shift+o", "orcha_picker")
rex.bind("cmd+o", "orcha_switch")
-- <<< orcha <<<
EOF
    if cmp -s "$TRY" "$LUA"; then
        :
    elif REX_CONFIG="$TRY" rex config check >/dev/null 2>&1; then
        cat "$TRY" >"$LUA"
        rex config reload >/dev/null 2>&1 || true
        REXKEY=1
    else
        say "Rex config: left alone, Rex rejected the orcha block."
    fi
    rm -f "$TRY"
fi

say ""
if [ -n "${ORCHA_NO_RC:-}" ]; then
    say "Shell completion: skipped (ORCHA_NO_RC is set). Load it yourself: eval \"\$(orcha completion zsh)\""
    case ":$PATH:" in *":$BIN_DIR:"*) ;; *) say "Add $BIN_DIR to your PATH." ;; esac
elif [ -n "$CHANGED" ]; then
    say "Shell completion: set up in$CHANGED"
    [ -n "$ALREADY" ] && say "                  already set up in$ALREADY"
    say "                  open a new terminal, or run: exec \$SHELL"
elif [ -n "$ALREADY" ]; then
    say "Shell completion: already set up in$ALREADY"
fi
if [ -n "$FISH" ]; then
    say "Shell completion: fish file installed at $FISH"
fi
if [ -z "${ORCHA_NO_RC:-}" ] && [ -z "$CHANGED$ALREADY$FISH" ]; then
    say "Shell completion: your shell is not bash, zsh or fish, so nothing was set up."
    say "                  orcha completion prints a script for those three shells."
fi

# Remote hosts are only touched when asked, since that copies a file onto other
# machines. `orcha deploy` installs the Linux x86_64 build that this binary carries.
if have rex; then
    say ""
    if [ -n "${ORCHA_DEPLOY:-}" ]; then
        say "Installing on your Rex hosts:"
        "$ORCHA" deploy || say "deploy failed, run it again later: orcha deploy"
    else
        say "Rex hosts: not deployed yet, this install only covers this machine."
        say "            To install or update orcha on all of them, run: orcha deploy"
    fi
fi
if [ -n "$REXKEY" ]; then
    say ""
    say "Rex: updated $LUA"
    say "     cmd+shift+o opens the picker, cmd+o is the quick switcher."
fi
say ""
say "Run: orcha"
