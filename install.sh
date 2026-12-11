#!/bin/sh
# Installs aq from the latest GitHub release.
#
#   curl -fsSL https://raw.githubusercontent.com/nodo-labs-uk/attention-queue/main/install.sh | sh
#
# AQ_INSTALL_DIR sets where the binary goes (default ~/.local/bin).
# AQ_NO_SETUP=1 skips running `aq setup` at the end.
set -eu

REPO="nodo-labs-uk/attention-queue"

say() { printf '%s\n' "$@"; }
fail() { printf 'aq install: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

build_name() {
	os=$(uname -s)
	arch=$(uname -m)
	case "$os/$arch" in
	Linux/x86_64 | Linux/amd64) echo aq-x86_64-linux ;;
	Darwin/arm64 | Darwin/aarch64) echo aq-aarch64-macos ;;
	Darwin/x86_64) echo aq-x86_64-macos ;;
	*) fail "there is no aq build for $os on $arch. Build it from source: cargo install --git https://github.com/$REPO" ;;
	esac
}

check_sum() {
	if have sha256sum; then
		sha256sum -c "$1.sha256" >/dev/null
	elif have shasum; then
		shasum -a 256 -c "$1.sha256" >/dev/null
	else
		fail "found neither sha256sum nor shasum to check the download"
	fi
}

main() {
	have curl || fail "curl is needed"
	have tar || fail "tar is needed"

	name=$(build_name)
	dir="${AQ_INSTALL_DIR:-$HOME/.local/bin}"
	url="https://github.com/$REPO/releases/latest/download/$name.tar.gz"

	tmp=$(mktemp -d)
	trap 'rm -rf "$tmp"' EXIT

	say "Downloading $name..."
	curl -fsSL -o "$tmp/$name.tar.gz" "$url" || fail "could not download $url"
	curl -fsSL -o "$tmp/$name.tar.gz.sha256" "$url.sha256" || fail "could not download $url.sha256"
	(cd "$tmp" && check_sum "$name.tar.gz") || fail "the download does not match its checksum"
	tar xzf "$tmp/$name.tar.gz" -C "$tmp"

	mkdir -p "$dir"
	install -m 755 "$tmp/$name/aq" "$dir/aq"
	say "Installed $("$dir/aq" --version 2>/dev/null || echo aq) to $dir/aq"

	case ":$PATH:" in
	*":$dir:"*) ;;
	*) say "" "$dir is not on your PATH. Add this line to your shell's startup file:" "  export PATH=\"$dir:\$PATH\"" ;;
	esac

	if ! have tmux; then
		if [ "$(uname -s)" = Darwin ]; then
			say "" "aq runs inside tmux. Install it with: brew install tmux"
		else
			say "" "aq runs inside tmux. Install it with your package manager, such as: sudo apt install tmux"
		fi
	fi

	# aq setup asks before it changes any agent's settings, so it needs the
	# terminal, not the pipe this script came in on.
	if [ "${AQ_NO_SETUP:-}" != 1 ] && [ -r /dev/tty ] && (: </dev/tty) 2>/dev/null; then
		say "" "Setting up the hooks for your agents:"
		"$dir/aq" setup </dev/tty || say "aq setup did not finish. Run it again with: aq setup"
	else
		say "" "Next, run: aq setup"
	fi
	say "Then start aq in a tmux window with: aq"
}

main "$@"
