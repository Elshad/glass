#!/bin/sh
# Glass installer: https://glassdesk.dev
#
#   curl -fsSL glassdesk.dev | sh
#
# Installs to ~/.glass, links `glass` into ~/.local/bin, then starts `glass setup`.
# Re-run any time to update.
set -eu

BASE="${GLASS_BASE:-https://glassdesk.dev}"
PREFIX="$HOME/.glass"
BIN_DIR="$HOME/.local/bin"

bold() { printf '\033[1m%s\033[0m\n' "$*"; }
info() { printf '  \033[36m›\033[0m %s\n' "$*"; }
fail() { printf '  \033[31m✗\033[0m %s\n' "$*" >&2; exit 1; }

echo
bold "Glass: your computer, in any browser"
echo

# On Windows (Git Bash, MSYS2, Cygwin, or WSL, whose Linux can't see the Windows desktop),
# point at the Windows installer instead.
windows() { fail "This is $1 on Windows. To control this PC, run this in PowerShell instead:  irm glassdesk.dev | iex"; }
case "$(uname -s)" in
  MINGW*|MSYS*) windows "Git Bash" ;;
  CYGWIN*) windows "Cygwin" ;;
  Linux) if [ -n "${WSL_DISTRO_NAME:-}" ] || grep -qi microsoft /proc/sys/kernel/osrelease 2>/dev/null; then windows "WSL"; fi ;;
esac

case "$(uname -s)-$(uname -m)" in
  Darwin-*)
    major=$(sw_vers -productVersion | cut -d. -f1)
    [ "$major" -ge 13 ] || fail "Glass needs macOS 13 (Ventura) or newer; this Mac has $(sw_vers -productVersion)."
    TARBALL="glass-latest-darwin-universal.tar.gz"
    ;;
  Linux-x86_64|Linux-aarch64|Linux-arm64)
    [ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ] || info "Glass on Linux needs a desktop session (Wayland or X11); run setup from inside it."
    arch=$(uname -m)
    [ "$arch" = arm64 ] && arch=aarch64
    TARBALL="glass-latest-linux-$arch.tar.gz"
    ;;
  Linux-*) fail "Glass on Linux supports x86_64 and ARM64 (aarch64); this machine is $(uname -m)." ;;
  *) fail "Glass runs on macOS, Linux and Windows (in PowerShell: irm glassdesk.dev | iex). Install it on the computer you want to control." ;;
esac

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# What's there already, so an update can say so (and skip the setup guide). The download
# says it too, so glassdesk.dev counts updates apart from new installs.
previous=$("$PREFIX/bin/glass" --version 2>/dev/null | cut -d' ' -f2 || true)

info "Downloading"
curl -fsSL -H "X-Glass-Previous: ${previous:-none}" "$BASE/releases/$TARBALL" -o "$tmp/glass.tar.gz" || fail "Download failed. Check your connection and try again."
curl -fsSL "$BASE/releases/$TARBALL.sha256" -o "$tmp/glass.sha256" || fail "Couldn't fetch the checksum."
expected=$(cut -d' ' -f1 < "$tmp/glass.sha256")
if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "$tmp/glass.tar.gz" | cut -d' ' -f1)
else
  actual=$(shasum -a 256 "$tmp/glass.tar.gz" | cut -d' ' -f1)
fi
[ "$expected" = "$actual" ] || fail "Checksum mismatch: the download is corrupt or was tampered with."

info "Installing to ~/.glass"
tar -xzf "$tmp/glass.tar.gz" -C "$tmp"
rm -rf "$PREFIX.new"
mv "$tmp/glass" "$PREFIX.new"
rm -rf "$PREFIX"
mv "$PREFIX.new" "$PREFIX"

mkdir -p "$BIN_DIR"
ln -sf "$PREFIX/bin/glass" "$BIN_DIR/glass"
glass_cmd=glass
case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *)
    # This shell won't see the PATH change until a new terminal opens.
    glass_cmd='~/.local/bin/glass'
    shell="${SHELL:-}"
    case "${shell##*/}-$(uname -s)" in
      bash-Darwin) shell_rc="$HOME/.bash_profile" ;;
      bash-*) shell_rc="$HOME/.bashrc" ;;
      fish-*) shell_rc="$HOME/.config/fish/config.fish" ;;
      *) shell_rc="$HOME/.zshrc" ;;
    esac
    line='export PATH="$HOME/.local/bin:$PATH"'
    [ "${shell_rc##*.}" = "fish" ] && line='fish_add_path $HOME/.local/bin'
    if ! grep -qs '.local/bin' "$shell_rc"; then
      mkdir -p "$(dirname "$shell_rc")"
      printf '\n# Added by the Glass installer\n%s\n' "$line" >> "$shell_rc"
      info "Added ~/.local/bin to your PATH in ${shell_rc##*/}"
    fi
    ;;
esac

version=$("$PREFIX/bin/glass" --version | cut -d' ' -f2)
if [ -z "$previous" ]; then
  info "Installed Glass $version"
elif [ "$previous" = "$version" ]; then
  info "Glass $version is the latest; reinstalled it"
else
  info "Updated Glass $previous → $version"
fi

# The service's pid while launchd has it running, else nothing.
service_pid() {
  launchctl print "$job" 2>/dev/null | awk '
    /^\tstate = / { running = ($3 == "running") }
    /^\tpid = / { pid = $3 }
    END { if (running) print pid }'
}

# Waits for a new process that stays up: launchd says "started" even when macOS then
# refuses to run the program.
service_up() {
  tries=0
  while [ "$tries" -lt 12 ]; do
    pid=$(service_pid)
    if [ -n "$pid" ] && [ "$pid" != "$old_pid" ]; then
      sleep 2
      [ "$(service_pid)" = "$pid" ] && return 0
    fi
    sleep 1
    tries=$((tries + 1))
  done
  return 1
}

# Registers the service afresh. macOS can hold on to the old program's signature and refuse
# the new one (OS_REASON_CODESIGNING) until then.
service_register() {
  launchctl bootout "$job" 2>/dev/null || true
  tries=0
  # It can take a few seconds to let go of the old one.
  until launchctl bootstrap "gui/$(id -u)" "$plist" 2>/dev/null; do
    tries=$((tries + 1))
    [ "$tries" -lt 10 ] || return 1
    sleep 1
  done
}

# An update replaces the binary; restart the background service onto it.
service=
running=
plist="$HOME/Library/LaunchAgents/dev.glassdesk.host.plist"
if [ -f "$plist" ]; then
  service=1
  job="gui/$(id -u)/dev.glassdesk.host"
  # Not loaded (nobody logged in at the screen, or turned off): left that way.
  if launchctl print "$job" >/dev/null 2>&1; then
    old_pid=$(service_pid)
    launchctl kickstart -k "$job" 2>/dev/null || true
    if service_up; then
      running=1
    else
      info "The Glass service didn't start; registering it again"
      # RunAtLoad is off when Glass doesn't start at login, so ask for it as well.
      if service_register && { launchctl kickstart "$job" 2>/dev/null || true; } && service_up; then running=1; fi
    fi
  fi
elif [ -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/glass.service" ]; then
  service=1
  if systemctl --user restart glass 2>/dev/null && sleep 2 && systemctl --user is-active --quiet glass; then running=1; fi
fi
[ -z "$running" ] || info "Restarted the Glass service"

# The Glass app (macOS): ~/Applications/Glass.app, in Spotlight and Launchpad.
app=
if [ "$(uname -s)" = Darwin ] && "$PREFIX/bin/glass" app --install >/dev/null 2>&1; then
  app=1
  info "Added Glass to your Applications"
fi

echo
# Already set up: the service keeps its settings and permissions, so skip the guide.
if [ -n "$previous" ] && [ -n "$service" ]; then
  [ -n "$running" ] || fail "Glass $version is installed, but its service isn't running. Start it with: $glass_cmd setup"
  bold "Glass is up to date and running. Open the Glass app for settings, or: $glass_cmd setup"
  exit 0
fi
# On the Mac's own screen, setup happens in the app; over SSH, in the terminal.
if [ -n "$app" ] && [ -z "${SSH_CONNECTION:-}" ]; then
  open "$HOME/Applications/Glass.app"
  bold "Glass is open: follow the steps in its window. (Or in a terminal: $glass_cmd setup)"
  exit 0
fi
# Piped from curl, stdin is this script, so the interactive setup reads the terminal.
if (exec < /dev/tty) 2>/dev/null; then
  exec "$PREFIX/bin/glass" setup < /dev/tty > /dev/tty 2>&1
else
  bold "Next: run  $glass_cmd setup"
fi
