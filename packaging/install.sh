#!/bin/sh
# The shell must read the entire compound command before executing it.
{
    set -eu
    umask 077

    # Release constants. The packager stamps these three values together.
    repository_url='@REPOSITORY_URL@'
    repository_fingerprint='@REPOSITORY_FINGERPRINT@'
    repository_key='@REPOSITORY_PUBLIC_KEY@'

    begin='# BEGIN myXstream repository'
    end='# END myXstream repository'
    pacman_config=/etc/pacman.conf
    keyring_files=/usr/share/pacman/keyrings
    units='myxstream-audiod.service myxstream-deckd.service'
    owned_packages='myxstream myxstream-common myxstream-audio myxstream-deck myxstream-gui myxstream-pi myxstream-bar myxstream-keyring rtkit'

    say() { printf '%s\n' "$*"; }
    die() { say "myxstream installer: $*" >&2; exit 1; }

    usage() {
        cat <<'HELP'
Usage: sh -s -- [--yes] [--no-rtkit] [--uninstall] [--help]

Install myXstream on Omarchy x86_64.
  --yes        Accept package installation and optional setup without prompting.
  --no-rtkit   Skip RTKit, including with --yes.
  --uninstall  Undo this installer's changes and keep your settings (--remove also works).
  --help       Show this help.
HELP
    }

    check_platform() {
        if [ "$(uname -m)" != x86_64 ] ||
            ! command -v pacman >/dev/null ||
            ! pacman -Qq omarchy >/dev/null 2>&1; then
            die 'This installer requires Omarchy on x86_64 with pacman.'
        fi
    }

    check_commands() {
        for command_name in id uname sudo pacman pacman-conf pacman-key gpg systemctl omarchy \
            awk cat cmp flock grep jq mkdir mktemp mv readlink rm sed sort stat tail touch; do
            command -v "$command_name" >/dev/null || die "required command is missing: $command_name"
        done
    }

    fingerprint() {
        awk -F: '
            $1 == "pub" { count++; primary = 1 }
            $1 == "sec" || $1 == "ssb" { secret = 1 }
            $1 == "fpr" && primary { value = $10; primary = 0 }
            END { if (count != 1 || secret || value == "") exit 1; print value }
        '
    }

    manual_removal() {
        say 'Undo the installer changes manually.' >&2
        if recorded repository; then
            say "  Remove the block from '$begin' through '$end' in $pacman_config." >&2
            say '  Delete the myxstream.db and myxstream.files caches and their signatures from the pacman sync directory.' >&2
        fi
        if collect_cleanup_keys; then
            while IFS= read -r fingerprint; do
                say "  Run: sudo pacman-key --delete $fingerprint (if still present)" >&2
            done <"$scratch/cleanup-keys"
        else
            say '  Keep the keyring package lists and compare them against the original keys in the installer state before deleting any keys.' >&2
        fi
        set --
        for package in $owned_packages; do
            if recorded "package-$package" && installed "$package"; then set -- "$@" "$package"; fi
        done
        if [ "$#" -gt 0 ]; then
            say '  Stop and disable the services and undo any bar registration you enabled.' >&2
            say "  Run: sudo pacman -R --unneeded -- $*" >&2
        fi
        say "  After undoing these changes, remove the installer state directory at $state." >&2
    }

    repository_conflict() {
        if [ "$remove" = true ]; then manual_removal; fi
        die "$1"
    }

    check_release() {
        case "$repository_url:$repository_fingerprint:$repository_key" in
            *@REPOSITORY_*) die 'not a released installer' ;;
        esac
        say "$repository_key" >"$scratch/key"
        gpg --homedir "$scratch/gnupg" --quiet --batch --with-colons --show-keys "$scratch/key" >"$scratch/key-info" ||
            die 'could not read the embedded repository key'
        actual=$(fingerprint <"$scratch/key-info") || die 'invalid embedded repository key'
        [ "$actual" = "$repository_fingerprint" ] || die 'repository key fingerprint mismatch'
    }

    # Compare the entire marked block. Refuse ambiguous or edited markers
    # before touching the keyring or deleting any part of the configuration.
    read_repository() {
        # Every package must carry a valid signature. The database signature is
        # not checked: pacman also reads it in queries run without root, which
        # fail where the keyring is readable by root only.
        printf '%s\n' "$begin" '[myxstream]' 'SigLevel = PackageRequired DatabaseNever' \
            "Server = $repository_url" "$end" >"$scratch/block"
        awk -v begin="$begin" -v end="$end" '
            $0 == begin { if (started++) exit 1; inside = 1 }
            inside { print }
            $0 == end { if (!inside) exit 1; inside = 0 }
            END { if (inside) exit 1 }
        ' "$pacman_config" >"$scratch/existing" || repository_conflict 'invalid myXstream repository markers'
        if [ -s "$scratch/existing" ]; then
            [ "$(cat -- "$scratch/block")" = "$(cat -- "$scratch/existing")" ] ||
                repository_conflict 'the marked myXstream repository differs from this release'
        fi
        pacman-conf --repo-list >"$scratch/repos"
        existing_repos=$(grep -cx myxstream "$scratch/repos") || [ "$?" -eq 1 ]
        if [ "$existing_repos" -gt 1 ] ||
            { [ "$existing_repos" -eq 1 ] && [ ! -s "$scratch/existing" ]; }; then
            repository_conflict 'a separate myXstream repository is already configured'
        fi
    }

    record() { touch -- "$state/$1"; }
    recorded() { [ -f "$state/$1" ]; }
    forget() { rm -f -- "$state/$1"; }
    installed() { pacman -Qq "$1" >/dev/null 2>&1; }
    privileged() ( umask 022; sudo "$@" )
    save() {
        cat >"$state/pending" && mv -f -- "$state/pending" "$state/$1"
    }

    is_owned_package() {
        case " $owned_packages " in
            *" $1 "*) return 0 ;;
            *) return 1 ;;
        esac
    }

    safe_state_file() {
        [ -f "$1" ] && [ ! -L "$1" ] && [ "$(stat -c '%u:%a:%h' -- "$1")" = "$uid:600:1" ]
    }

    validate_state() {
        for entry in "$state"/* "$state"/.[!.]* "$state"/..?*; do
            [ -e "$entry" ] || [ -L "$entry" ] || continue
            safe_state_file "$entry" || die 'unsafe installer state entry'
            if [ "${entry##*/}" != lock ] && ! recorded release; then
                die 'installer state has no release identity'
            fi
            case "${entry##*/}" in
                lock|pending|release|original-keys|cleanup-keys|key|key-signed|repository|repository-no-newline|bar-enabled|bar-registration|\
                enable-myxstream-audiod.service|enable-myxstream-deckd.service|\
                start-myxstream-audiod.service|start-myxstream-deckd.service) ;;
                package-*)
                    is_owned_package "${entry##*/package-}" || die 'unexpected package in installer state'
                    ;;
                *) die 'unexpected installer state entry' ;;
            esac
            case "${entry##*/}" in
                release|pending) ;;
                key|original-keys|cleanup-keys)
                    if grep -Eqv '^[A-F0-9]{40}$' "$entry"; then
                        die 'invalid key fingerprint in installer state'
                    fi
                    ;;
                *) [ ! -s "$entry" ] || die 'unexpected contents in installer state' ;;
            esac
        done
    }

    key_is_present() {
        grep -Fxq "$1" "$scratch/keyring"
    }

    read_keyring() {
        # Keep the captured public fingerprints readable only by this user.
        LC_ALL=C privileged pacman-key --finger >"$scratch/fingerprints" || return 1
        # GnuPG may group the hex digits or put the key type on its own line.
        awk '{ gsub(/[[:blank:]]/, ""); if (length($0) == 40 && /^[[:xdigit:]]+$/) print toupper($0) }' \
            "$scratch/fingerprints" >"$scratch/keyring"
    }

    bootstrap_fingerprint() {
        if recorded key; then
            cat -- "$state/key"
        fi
    }

    read_keyring_lists() {
        awk '
            length($0) != 43 || $0 !~ /^[[:xdigit:]]+:4:$/ { exit 1 }
            { print toupper(substr($0, 1, 40)) }
        ' "$keyring_files/myxstream-trusted" >"$scratch/trusted" &&
        awk '
            length($0) != 40 || $0 !~ /^[[:xdigit:]]+$/ { exit 1 }
            { print toupper($0) }
        ' "$keyring_files/myxstream-revoked" >"$scratch/revoked"
    }

    keyring_trusts_release_key() {
        installed myxstream-keyring &&
            read_keyring_lists &&
            grep -Fxq "$repository_fingerprint" "$scratch/trusted" &&
            ! grep -Fxq "$repository_fingerprint" "$scratch/revoked"
    }

    key_is_locally_signed() {
        gpg_dir=$(pacman-conf gpgdir) || return 1
        [ -n "$gpg_dir" ] || return 1
        # Use the primary key pacman uses to certify keys in its own keyring.
        privileged gpg --homedir "$gpg_dir" --batch --no-auto-key-retrieve --no-auto-check-trustdb \
            --with-colons --list-secret-keys >"$scratch/local-keys" 2>/dev/null || return 1
        local_signer=$(awk -F: '$1 == "sec" { primary = 1 }
            $1 == "fpr" && primary { print $10; exit }' "$scratch/local-keys") || return 1
        [ -n "$local_signer" ] || return 1
        privileged gpg --homedir "$gpg_dir" --batch --no-auto-key-retrieve --no-auto-check-trustdb \
            --no-sig-cache --with-colons --check-signatures "$repository_fingerprint" \
            >"$scratch/local-signatures" 2>/dev/null || return 1
        awk -F: -v signer="$local_signer" -v key="$repository_fingerprint" '
            $1 == "pub" { usable = ($2 ~ /^[fu]$/ && $12 ~ /S/ && $12 !~ /D/); target = 0; primary = 1 }
            $1 == "fpr" && primary { target = (usable && $10 == key); primary = 0 }
            $1 == "sig" && target && $2 == "!" && $11 ~ /^1[0-3]l$/ && $13 == signer { certified = 1 }
            END { exit !certified }
        ' "$scratch/local-signatures"
    }

    read_keyring_certificates() {
        gpg --homedir "$scratch/gnupg" --quiet --batch --with-colons \
            --show-keys "$keyring_files/myxstream.gpg" >"$scratch/certificates" || return 1
        awk -F: '
            $1 == "pub" { primary = 1 }
            $1 == "fpr" && primary {
                if (length($10) != 40 || $10 !~ /^[[:xdigit:]]+$/) exit 1
                print toupper($10)
                primary = 0
            }
        ' "$scratch/certificates"
    }

    collect_cleanup_keys() {
        bootstrap_fingerprint >"$scratch/candidates" || return 1
        if recorded cleanup-keys; then
            cat -- "$state/cleanup-keys" >>"$scratch/candidates" || return 1
        fi
        if installed myxstream-keyring; then
            # Without a baseline, the installer cannot distinguish shared keys.
            recorded original-keys && read_keyring_lists || return 1
            cat -- "$scratch/trusted" "$scratch/revoked" >>"$scratch/candidates" || return 1
            # Pacman also imports certificates with no trust or revocation entry.
            read_keyring_certificates >>"$scratch/candidates" || return 1
        fi
        if recorded original-keys; then
            awk 'FILENAME == ARGV[1] { original[$0] = 1; next } !($0 in original)' \
                "$state/original-keys" "$scratch/candidates" >"$scratch/owned-keys" || return 1
        else
            cat -- "$scratch/candidates" >"$scratch/owned-keys" || return 1
        fi
        LC_ALL=C sort -u "$scratch/owned-keys" >"$scratch/cleanup-keys"
    }

    add_repository() {
        bootstrap=$(bootstrap_fingerprint) || return 1
        if [ -s "$scratch/existing" ] &&
            { [ "$bootstrap" != "$repository_fingerprint" ] || recorded key-signed; }; then
            return 0
        fi
        read_keyring || return 1
        if ! key_is_present "$repository_fingerprint"; then
            say "$repository_fingerprint" | save key || return 1
            bootstrap=$repository_fingerprint
            privileged pacman-key --add "$scratch/key" || return 1
        fi
        if [ "$bootstrap" = "$repository_fingerprint" ] && ! recorded key-signed; then
            privileged pacman-key --lsign-key "$repository_fingerprint" || return 1
            record key-signed || return 1
        fi
        if [ ! -s "$scratch/existing" ]; then
            record repository || return 1
            if [ -s "$pacman_config" ] && ! tail -c 1 -- "$pacman_config" | grep -qx ''; then
                record repository-no-newline || return 1
            fi
            privileged sed -i --follow-symlinks -e "\$r $scratch/block" -- "$pacman_config" || return 1
            changed=true
        fi
    }

    refresh_repository() {
        # Keep the effective pacman options and refresh only our database.
        pacman-conf >"$scratch/pacman-effective" || return 1
        awk '
            /^\[/ { options = ($0 == "[options]") }
            options { print }
        ' "$scratch/pacman-effective" >"$scratch/pacman-sync" || return 1
        cat -- "$scratch/block" >>"$scratch/pacman-sync" || return 1
        privileged pacman --config "$scratch/pacman-sync" -Sy
    }

    ask() {
        [ "$yes" = true ] && return 0
        [ "$terminal" = true ] || return 1
        printf '%s [y/N] ' "$1" >/dev/tty
        IFS= read -r answer </dev/tty || return 1
        case "$answer" in y|Y|yes|YES|Yes) return 0 ;; *) return 1 ;; esac
    }

    install_package() {
        question=$1
        shift
        # Pacman checks the signed database here too, and the keyring may be
        # readable by root only.
        if ! privileged pacman -S --needed --noconfirm --print-format '%n' "$@" >"$scratch/transaction"; then
            return 2
        fi
        say 'Packages in this pacman transaction:'
        while IFS= read -r package; do
            case "$package" in
                ''|*[!a-zA-Z0-9@._+-]*) say 'Invalid package name in the pacman transaction.' >&2; return 2 ;;
            esac
            say "  $package"
        done <"$scratch/transaction"
        ask "$question" || return 1
        while IFS= read -r package; do
            if is_owned_package "$package" && ! installed "$package"; then
                record "package-$package" || return 2
            fi
        done <"$scratch/transaction"
        if ! privileged pacman -S --needed --noconfirm "$@"; then
            for package in $owned_packages; do
                if recorded "package-$package" && ! installed "$package"; then forget "package-$package"; fi
            done
            return 2
        fi
        changed=true
    }

    stale_databases() {
        die 'Pacman could not resolve or fetch the packages. Your system package databases are probably out of date. Update the system with its own updater first, then rerun this installer.'
    }

    offer_rtkit() {
        if ! installed rtkit; then
            gap='realtime unavailable: node hosts run without realtime priority; audio may crackle or drop out under load'
            say "WARNING: $gap" >&2
            if [ "$no_rtkit" = false ] && { [ "$terminal" = true ] || [ "$yes" = true ]; }; then
                install_package 'Install RTKit for realtime scheduling?' rtkit || [ "$?" -eq 1 ] || stale_databases
            fi
        fi
    }

    services_ready() {
        for unit in $units; do
            systemctl --user is-enabled --quiet "$unit" &&
                systemctl --user is-active --quiet "$unit" || return 1
        done
    }

    enable_services() {
        for unit in $units; do
            if ! systemctl --user is-enabled --quiet "$unit"; then
                record "enable-$unit"
                systemctl --user enable "$unit"
                changed=true
            fi
            if ! systemctl --user is-active --quiet "$unit"; then
                record "start-$unit"
                systemctl --user start "$unit"
                changed=true
            fi
        done
    }

    bar_status() {
        myxstream bar status --json >"$scratch/bar" || return 1
        jq -e '(.installed | type == "boolean") and (.enabled | type == "boolean")' \
            "$scratch/bar" >/dev/null
    }

    register_bar() {
        if ! jq -e '.installed' "$scratch/bar" >/dev/null &&
            [ ! -e "$bar_link" ] && [ ! -L "$bar_link" ]; then
            record bar-registration
        fi
        record bar-enabled
        # Register the packaged source, even if a development override is set.
        (unset MYXSTREAM_QUICKSHELL_PLUGIN; myxstream bar start)
        changed=true
    }

    settings_kept() {
        say 'Your settings and data remain in:'
        printf '  %s\n' "$config_home/myxstream" "$data_home/myxstream" "$state_home/myxstream"
    }

    undo() {
        undo_marker=$1
        shift
        if "$@"; then forget "$undo_marker"; else
            say "Could not undo $undo_marker. Rerun --uninstall to retry." >&2
            cleanup_failed=true
        fi
    }

    # Called by undo so the other removal steps still run if editing fails.
    # shellcheck disable=SC2329
    remove_block() {
        if recorded repository-no-newline && [ "$(tail -n 1 -- "$pacman_config")" = "$end" ]; then
            # Remove the separator inserted by sed along with the final block.
            privileged sed --follow-symlinks -zi \
                -e "s/\n$begin\n\[myxstream\]\nSigLevel = PackageRequired DatabaseNever\n[^\n]*\n$end\n\?$//" -- "$pacman_config"
        else
            privileged sed --follow-symlinks -i -e "/^$begin\$/,/^$end\$/d" -- "$pacman_config"
        fi
        # Leave no stale copy of the repository's database behind.
        privileged rm -f -- /var/lib/pacman/sync/myxstream.db /var/lib/pacman/sync/myxstream.db.sig \
            /var/lib/pacman/sync/myxstream.files /var/lib/pacman/sync/myxstream.files.sig
    }

    # Called by undo so a cancelled sudo can be retried separately.
    # shellcheck disable=SC2329
    remove_keys() {
        [ -s "$state/cleanup-keys" ] || return 0
        read_keyring || return 1
        while IFS= read -r fingerprint; do
            if key_is_present "$fingerprint"; then privileged pacman-key --delete "$fingerprint" || return 1; fi
        done <"$state/cleanup-keys"
    }

    remove_repository() {
        if recorded repository; then
            if [ -s "$scratch/existing" ]; then undo repository remove_block; else forget repository; fi
        fi
        if ! recorded repository; then forget repository-no-newline; fi
    }

    remove_signing_keys() {
        if recorded cleanup-keys; then undo cleanup-keys remove_keys; fi
        if ! recorded cleanup-keys; then
            forget key
            forget key-signed
        fi
    }

    save_cleanup_keys() {
        collect_cleanup_keys || die 'Could not read the keys for removal. Rerun this installer to retry.'
        if ! recorded cleanup-keys || ! cmp -s "$state/cleanup-keys" "$scratch/cleanup-keys"; then
            save cleanup-keys <"$scratch/cleanup-keys" ||
                die 'Could not record keys for removal. Rerun this installer to retry.'
        fi
    }

    rollback_repository() {
        # The selected package transaction may have completed before a hook
        # reported a failure. Preserve the repository and ownership in that case.
        if ! installed myxstream-keyring && { ! recorded package-myxstream || ! installed myxstream; }; then
            save_cleanup_keys
            read_repository
            remove_repository
            remove_signing_keys
            if [ "$cleanup_failed" = false ]; then forget original-keys; forget release; fi
        fi
    }

    uninstall() {
        save_cleanup_keys
        if recorded bar-enabled; then
            if ! command -v myxstream >/dev/null || ! installed myxstream-common; then
                say 'Skipped disabling the bar with myxstream because the CLI package is absent.'
                forget bar-enabled
            elif bar_status; then
                if jq -e '.enabled' "$scratch/bar" >/dev/null; then
                    undo bar-enabled myxstream bar stop
                else
                    forget bar-enabled
                fi
            else
                say 'Could not check the bar status. Rerun --uninstall to retry.' >&2
                cleanup_failed=true
            fi
        fi
        if recorded bar-registration; then
            if [ -L "$bar_link" ] && [ "$(readlink -- "$bar_link")" = /usr/share/myxstream/quickshell ]; then
                undo bar-registration omarchy plugin remove app.myxstream --yes
                if ! recorded bar-registration; then forget bar-enabled; fi
            else
                forget bar-registration
            fi
        fi

        for unit in $units; do
            if ! recorded "start-$unit" && ! recorded "enable-$unit"; then continue; fi
            case "$unit" in
                myxstream-audiod.service) unit_package=myxstream-audio ;;
                myxstream-deckd.service) unit_package=myxstream-deck ;;
            esac
            load_state=not-found
            if installed "$unit_package"; then
                if ! load_state=$(systemctl --user show --property=LoadState --value "$unit") &&
                    [ "$load_state" != not-found ]; then
                    say "Skipped $unit because its user manager is unavailable. Rerun --uninstall to retry."
                    cleanup_failed=true
                    continue
                fi
            fi
            if [ "$load_state" = not-found ] || [ -z "$load_state" ]; then
                say "Skipped $unit because it is absent or unloaded."
                forget "start-$unit"
                forget "enable-$unit"
                continue
            fi
            if recorded "start-$unit"; then
                undo "start-$unit" systemctl --user stop "$unit"
            fi
            if recorded "enable-$unit"; then
                undo "enable-$unit" systemctl --user disable "$unit"
            fi
        done

        set --
        for package in $owned_packages; do
            if recorded "package-$package" && installed "$package"; then
                set -- "$@" "$package"
            fi
        done
        if [ "$#" -eq 0 ] || privileged pacman -R --unneeded --noconfirm -- "$@"; then
            for package do
                if installed "$package"; then
                    say "Keeping $package because another package needs it."
                fi
            done
            for package in $owned_packages; do forget "package-$package"; done
            remove_signing_keys
        else
            say 'Could not remove the packages. Rerun --uninstall to retry.' >&2
            cleanup_failed=true
        fi
        remove_repository
        if [ "$cleanup_failed" = true ]; then
            settings_kept
            die 'Some installer changes could not be undone.'
        fi
        forget original-keys
        forget release
        say 'myXstream installer changes removed.'
        settings_kept
    }

    yes=false
    no_rtkit=false
    remove=false
    for option do
        case "$option" in
            --yes) yes=true ;;
            --no-rtkit) no_rtkit=true ;;
            --uninstall|--remove) remove=true ;;
            --help) usage; exit 0 ;;
            *) usage >&2; die "unknown option: $option" ;;
        esac
    done

    case "$repository_url" in
        @REPOSITORY_URL@) die 'not a released installer' ;;
    esac
    check_commands
    uid=$(id -u)
    [ "$uid" != 0 ] || die 'Run this installer as your regular user, without sudo.'
    check_platform
    config_home=${XDG_CONFIG_HOME:-"$HOME/.config"}
    data_home=${XDG_DATA_HOME:-"$HOME/.local/share"}
    state_home=${XDG_STATE_HOME:-"$HOME/.local/state"}
    state="$state_home/myxstream-installer"
    bar_link="$config_home/omarchy/plugins/app.myxstream"

    scratch=$(mktemp -d /tmp/myxstream-installer.XXXXXXXX)
    trap 'rm -rf -- "$scratch"' 0
    trap 'exit 1' HUP INT TERM
    mkdir -m 0700 -- "$scratch/gnupg"
    if [ "$remove" = false ]; then check_release; fi
    case "$repository_url" in
        file://*|http://*) say 'local test installer' ;;
    esac
    if [ -L "$state" ]; then die 'the installer state directory is a symlink'; fi
    if [ "$remove" = true ] && [ ! -e "$state" ]; then
        say 'No myXstream installer changes to remove.'
        settings_kept
        exit 0
    fi

    terminal=false
    if ( : </dev/tty ) 2>/dev/null; then terminal=true; fi
    if [ "$remove" = false ] && [ "$terminal" = false ] && [ "$yes" = false ] &&
        { ! installed myxstream || ! installed myxstream-keyring; }; then
        die 'No terminal available. Rerun in a terminal or use sh -s -- --yes to confirm package installation.'
    fi

    mkdir -p -- "$state"
    [ -d "$state" ] && [ "$(stat -c '%u:%a' -- "$state")" = "$uid:700" ] ||
        die 'unsafe installer state directory'
    if [ -e "$state/lock" ] || [ -L "$state/lock" ]; then
        safe_state_file "$state/lock" || die 'unsafe installer state lock'
    fi
    exec 9>>"$state/lock"
    flock -n 9 || die 'another myXstream installer is running for this user'
    validate_state
    forget pending
    cleanup_failed=false
    rotated=false
    if recorded release; then
        if ! {
            IFS= read -r previous_fingerprint && IFS= read -r previous_url && ! IFS= read -r _
        } <"$state/release" ||
            ! printf '%s\n' "$previous_fingerprint" | grep -Eq '^[A-F0-9]{40}$'; then
            die 'invalid release identity in installer state'
        fi
        if [ "$previous_url" != "$repository_url" ]; then
            repository_conflict 'The repository URL or key changed since this installation.'
        fi
        if [ "$remove" = false ] && [ "$previous_fingerprint" != "$repository_fingerprint" ]; then
            keyring_trusts_release_key ||
                die 'The repository URL or key changed since this installation. Rerun this installer with --uninstall, then install again.'
            key_is_locally_signed ||
                die 'The repository URL or key changed since this installation. Run sudo pacman-key --populate myxstream and retry. If the change is still refused, rerun with --uninstall, then install again.'
            rotated=true
        fi
    elif [ "$remove" = true ]; then
        say 'No myXstream installer changes to remove.'
        settings_kept
        exit 0
    fi

    read_repository
    if [ "$remove" = true ]; then
        uninstall
        exit 0
    fi
    if ! recorded release; then
        printf '%s\n' "$repository_fingerprint" "$repository_url" >"$state/release"
    fi

    repository_unreachable() {
        die 'Could not download the myXstream package repository. Check the network connection, then rerun this installer.'
    }

    changed=$rotated
    if ! recorded original-keys; then
        if ! read_keyring || ! save original-keys <"$scratch/keyring"; then
            die 'Could not record the starting pacman keyring. Rerun this installer to try again.'
        fi
    fi
    if ! add_repository; then
        rollback_repository
        die 'Could not prepare the repository. Rerun this installer to try again.'
    fi
    if [ ! -s "$scratch/existing" ] || ! installed myxstream || ! installed myxstream-keyring; then
        if ! refresh_repository; then rollback_repository; repository_unreachable; fi
    fi
    if ! installed myxstream || ! installed myxstream-keyring; then
        set -- myxstream/myxstream-keyring
        if ! installed myxstream; then set -- myxstream/myxstream "$@"; fi
        if install_package 'Proceed with this package installation?' "$@"; then
            :
        else
            result=$?
            rollback_repository
            [ "$cleanup_failed" = false ] || die 'Cleanup was incomplete. Rerun with --uninstall to retry.'
            [ "$result" -eq 1 ] || stale_databases
            say 'Package installation cancelled.'
            exit 0
        fi
    fi
    save_cleanup_keys
    if [ "$rotated" = true ]; then
        printf '%s\n' "$repository_fingerprint" "$repository_url" | save release
        say 'Recorded the new repository signing key.'
    fi

    if [ "$terminal" = false ] && [ "$yes" = false ]; then
        say 'No terminal available. Declining RTKit, user services and bar registration.'
    fi
    offer_rtkit
    if [ "$terminal" = true ] || [ "$yes" = true ]; then
        if ! services_ready && ask 'Enable the myXstream user services now and at login?'; then
            enable_services
        fi
        command -v myxstream >/dev/null || die 'required command is missing: myxstream'
        if bar_status; then
            if ! jq -e '.enabled' "$scratch/bar" >/dev/null &&
                ask 'Register the myXstream bar panel for this user?'; then
                register_bar
            fi
        else
            die 'Could not determine the current bar registration. Rerun the installer to try again.'
        fi
    fi
    if [ "$changed" = true ]; then say 'myXstream installation complete.'
    else say 'myXstream is already installed. No changes made.'; fi
    exit 0
}
