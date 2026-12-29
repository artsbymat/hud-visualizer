# HUD Visualizer

`hudv` displays keyboard shortcuts and mouse activity on a click-through Wayland overlay. Development targets Hyprland on Linux. Cursor tracking is disabled.

## Build and preview

Use Rust 2021 with a recent stable toolchain (tested with Rust 1.100), a C linker, libxkbcommon, xkeyboard-config and DejaVu Sans Bold. On Arch, the font package is `ttf-dejavu`. The application loads the system font at runtime. No font files are bundled.

```sh
cargo build --release --locked
cargo install --path . --locked
hudv daemon
```

Keep the daemon in the foreground. In another terminal run the following commands.

```sh
hudv preview
hudv preview history
hudv status
hudv pause
hudv resume
hudv stop
```

Preview uses synthetic input and a US layout. Only one daemon runs per runtime directory. Use `hudv protocols` for Wayland capabilities and `hudv session` to check session eligibility without opening input devices.

## Opt-in activity

Stop the preview daemon before starting `hudv daemon --activity`. This reads input devices across applications. Use it only in a trusted, unlocked session. Pause before entering secrets. There is no password-field detection. Lock transitions and device revocation still need live testing. A session monitor disconnect stops the daemon.

Run as the desktop user. Use existing active-session permissions where available. If device access is missing, ask the administrator to grant read access only to approved event nodes for the active session. Avoid permanent input group access. Stop the daemon before revocation to close existing descriptors. Remove any added ACL entries or device rules and verify the original access settings before restarting. The program does not change permissions on devices.

Example Hyprland bindings for configurations using hyprlang and a PATH containing `hudv` follow.

```ini
bind = SUPER SHIFT, H, exec, hudv toggle
bind = SUPER SHIFT, K, exec, hudv toggle keyboard
bind = SUPER SHIFT, M, exec, hudv toggle mouse
```

The optional [user unit](packaging/hudv.service) starts preview only. Copy it to `~/.config/systemd/user/`, run `systemctl --user daemon-reload` and start it with `systemctl --user start hudv.service` in a graphical session with WAYLAND_DISPLAY imported into the user manager. Use one startup method. Stop with `systemctl --user stop hudv.service`. To uninstall, remove the copied unit, reload the user manager and run `cargo uninstall hud-visualizer`.

## Configuration

Copy [config/default.toml](config/default.toml) to `$XDG_CONFIG_HOME/hud-visualizer/config.toml` or `~/.config/hud-visualizer/config.toml`. Saving or running `hudv reload` applies valid changes and clears transient activity. Invalid edits retain the previous settings. Runtime profile and toggle selections survive reloads.

| Setting | Values |
| --- | --- |
| version | 1 |
| profile | tutorial, presentation or minimal. The last two disable mouse activity unless overridden. Switch with `hudv profile minimal` or another profile name. |
| hud.position | top-left, top-center, top-right, left, center, right, bottom-left, bottom-center, bottom-right |
| hud.monitor | active, all or a Hyprland output name. A missing name falls back to the focused output. Without monitor metadata the compositor chooses a single output. |
| hud.margin_x, hud.margin_y | 0–4096 logical pixels |
| keyboard.enabled, mouse.enabled | Independent booleans |
| keyboard.mode | shortcut shows modifiers and shortcuts. keyboard adds standalone Escape, F1–F12, arrows and Delete in a single row. history adds those keys with multiple rows. Ordinary typing stays hidden by default. |
| keyboard.labels | hybrid, text or symbol |
| keyboard.history_rows | 1–3, newest nearest the anchor |
| animation.display_duration | 100–10000 milliseconds after release |
| privacy.allow_plain_keys | Defaults to false. Set to true with keyboard.mode set to `keyboard` or `history` to show letters, digits, punctuation, editing and keypad keys. Letter case follows the XKB layout, Shift and Caps Lock at key press. Shortcut mode always filters plain typing. AltGr combinations remain suppressed. |
| privacy.excluded_apps | Array of exact, case-sensitive Hyprland classes. Unknown focus suppresses capture when exclusions are configured. |
| theme.name | aurora, monochrome, midnight, frost or the name of a file under `themes/` beside the config, without its .toml suffix |

**Showing ordinary keys can expose passwords and private messages in recordings.** Pause before entering sensitive text. Set `allow_plain_keys` back to false to restore filtering.

For a custom theme, save the following as `themes/ocean.toml` and select `ocean`. The optional `[theme.colors]` table in the main config overrides file colors. Roles are primary, secondary, positive, accent, danger, info, neutral and muted.

```toml
base = "midnight"

[colors]
primary = "#67D4F1"
info = "primary"
```

## Timing

Run `hudv benchmark 10` to warm up and `hudv benchmark 60` three times for a synthetic three-row workload. Event timing starts at the scheduled chord or repeat tick. A coalesced batch uses the earliest included event. Commit timing ends after local submission and a flush attempt. Presentation timing uses compositor feedback on CLOCK_MONOTONIC. A presented buffer can contain transparent or unchanged pixels. These numbers exclude device input and daemon policy checks.

## Local Arch package

The [PKGBUILD](packaging/PKGBUILD) checks a local snapshot of the tested source. Build from the repository root with Arch build tools installed.

```sh
mkdir -p target/arch
git archive --format=tar --prefix=hud-visualizer-0.0.0/ cb5544a179b112f04ef7a9aa887a4b6dcd97681b Cargo.toml Cargo.lock config/default.toml src tests > target/arch/hud-visualizer-0.0.0.tar
cp packaging/PKGBUILD target/arch/
cd target/arch
makepkg
```

This snapshot is for local testing. Public distribution needs a project license, dependency notices, a published source archive, maintainer details and a clean chroot check. The repository does not specify a license for the project.
