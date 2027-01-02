# HUD Visualizer

`hudv` displays keyboard shortcuts and mouse activity on a click-through Wayland overlay. Development targets Hyprland on Linux. An experimental cursor halo is disabled by default.

## Build and preview

Use Rust 2021 with a recent stable toolchain (tested with Rust 1.100), a C linker, pkg-config, libdbus-1 with development headers, libxkbcommon, xkeyboard-config and DejaVu Sans Bold. On Arch, the font package is `ttf-dejavu`. The application loads the system font at runtime. No font files are bundled.

```sh
cargo build --release --locked
cargo install --path . --locked
hudv daemon
```

Keep the daemon in the foreground. In another terminal run the following commands.

```sh
hudv preview
hudv preview history
hudv preview cursor right
hudv status
hudv pause
hudv resume
hudv stop
```

Preview uses synthetic input and a US layout. Only one daemon runs per runtime directory. Use `hudv protocols` for Wayland capabilities and `hudv session` to check session eligibility without opening input devices.

## Desktop launcher and system tray

Choose **HUD Visualizer** to start live activity (`hudv daemon --activity`). It reads input across applications when session and device permissions allow. Pause before typing secrets. Choose **HUD Visualizer Preview** for synthetic examples without opening input devices (`hudv daemon`). Both use the same tray and single-instance lock. Quit the current daemon from the tray or run `hudv stop` before changing modes. Launching a second instance leaves the existing mode and pause state intact.

A desktop notification reports an existing instance, startup failure or unavailable input devices when a notification service is present. Run `hudv status` to check the active mode and `input_unavailable`. A stale user entry under `~/.local/share/applications` overrides the system launcher. Check its Exec line after upgrading.

For a local Cargo installation, ensure the graphical session can find `hudv` on PATH. Install the desktop files from the repository root.

```sh
data="${XDG_DATA_HOME:-$HOME/.local/share}"
install -Dm644 packaging/hud-visualizer.desktop "$data/applications/hud-visualizer.desktop"
install -Dm644 packaging/hud-visualizer-preview.desktop "$data/applications/hud-visualizer-preview.desktop"
install -Dm644 packaging/hud-visualizer.svg "$data/icons/hicolor/scalable/apps/hud-visualizer.svg"
```

The tray uses the session D-Bus, a KDE StatusNotifierItem watcher and a DBusMenu host such as Waybar with its tray module enabled. An absent host or unavailable bus leaves the CLI usable. A watcher restart triggers registration again. Set `[tray]` with `enabled = false` to disable the tray, then reload. No panel configuration is changed. Tests use a private `dbus-daemon`.

Open the icon menu to pause or resume, toggle keyboard and mouse, select a profile, reload settings or quit. Green indicates preview, blue activity mode, yellow pause, gray session suppression and red a configuration or backend error. Preview mode offers synthetic HUD and cursor examples. The live cursor switch requires an activity daemon. Open Configuration uses `xdg-open` on the TOML file, or its directory when the file is missing.

Cursor style selections are runtime overrides. They survive reload and expire on daemon exit. They do not edit TOML or turn on tracking. Selecting a click effect enables effects, while None disables them. Visibility controls apply to live tracking. The same overrides are available from the CLI.

```sh
hudv cursor visibility always  # always, movement, click
hudv cursor shape circle       # circle, squircle, rhombus
hudv cursor effect ripple      # ripple, pulse, flash, none
```

## Opt-in activity

Stop the preview daemon before starting `hudv daemon --activity`. This reads input devices across applications. Use it only in a trusted, unlocked session. Pause before entering secrets. There is no password-field detection. Lock transitions and device revocation still need live testing. A session monitor disconnect stops the daemon.

Run as the desktop user. The daemon filters event nodes using Linux sysfs key capabilities before opening devices read-only. A lost synchronization report clears transient state and reopens eligible devices. Use existing active-session permissions where available. If device access is missing, ask the administrator to grant read access only to approved event nodes for the active session. Avoid permanent input group access. Stop the daemon before revocation to close existing descriptors. Remove any added ACL entries or device rules and verify the original access settings before restarting. The program does not change permissions on devices.

Example Hyprland bindings for configurations using hyprlang and a PATH containing `hudv` follow.

```ini
bind = SUPER SHIFT, H, exec, hudv toggle
bind = SUPER SHIFT, K, exec, hudv toggle keyboard
bind = SUPER SHIFT, M, exec, hudv toggle mouse
bind = SUPER SHIFT, S, exec, hudv spotlight toggle
```

The optional [user unit](packaging/hudv.service) starts preview only. Copy it to `~/.config/systemd/user/`, run `systemctl --user daemon-reload` and start it with `systemctl --user start hudv.service` in a graphical session with WAYLAND_DISPLAY imported into the user manager. Use one startup method. Stop with `systemctl --user stop hudv.service`. To uninstall, remove the copied unit, reload the user manager and run `cargo uninstall hud-visualizer`.

## Spotlight

Run `hudv daemon --activity` and choose Spotlight in the tray or use `hudv spotlight toggle`. Spotlight dims the pointer's monitor by 65% outside a soft circle. It passes clicks through and works independently of the cursor halo.

Use `hudv spotlight 240` to set the radius in logical pixels (48–600, default 180). The command also accepts `on`, `off` and `status`. Pausing, losing session access or stopping the daemon turns Spotlight off. It requires cursor metadata access, Wayland viewporter and fractional scale support.

## Configuration

Use `hudv config path` to locate the file, `hudv config default` for the bundled TOML and `hudv config check` to validate it. A missing file uses the bundled defaults. `hudv config show` prints a JSON summary of the loaded file with defaults applied. It omits the theme, monitor name, application names and runtime overrides. These commands work without a daemon.

Use `hudv keyboard on`, `hudv keyboard off`, `hudv mouse on` or `hudv mouse off` for explicit runtime overrides. `hudv cursor status` reports the configured switch and backend state. Only an activity daemon accepts `hudv cursor on`, `hudv cursor off` and `hudv cursor toggle`. Existing `hudv toggle` commands still work.

The mouse panel shows ×2 or ×3 for consecutive presses of the same button on one device within 350 ms of each other. The fourth press starts a new sequence. Movement of at least eight raw mouse counts or about 3 mm on a calibrated touchpad interrupts the sequence. With a button held, that movement shows Drag until release, then Drop. Drop indicates a release after movement. The HUD cannot tell whether an application accepted an item.

With cursor effects enabled, repeated clicks show two or three dots. The hold ring thickens while dragging and the configured click effect plays at the release position.

On compatible touchpads, the HUD interprets a short one-finger tap as a left click. Tap again within 180 ms and keep your finger down to show a held button while dragging. Two- and three-finger taps show right and middle clicks. The mouse panel animates fingertip positions for 480 ms. Beside the cursor, repeated wheel steps and two-finger scrolling keep the dots moving continuously. Faster input shortens the cycle from 480 ms to as little as 200 ms. After 150 ms without another step in a series, the dots slow down and fade over 160 ms. Two-finger scrolling shows arrows in the direction of finger movement. Three- and four-finger swipes show the finger count and direction. Pinch in and out require separate contact positions. The HUD interprets raw events independently of compositor settings, including natural scrolling and button mappings.

Copy [config/default.toml](config/default.toml) to `$XDG_CONFIG_HOME/hud-visualizer/config.toml` or `~/.config/hud-visualizer/config.toml`. Saving or running `hudv reload` applies valid changes and clears transient activity. Invalid edits retain the previous settings. Runtime profile and toggle selections survive reloads.

| Setting | Values |
| --- | --- |
| version | 1 |
| profile | tutorial, presentation or minimal. The last two disable mouse activity unless overridden. Switch with `hudv profile minimal` or another profile name. |
| hud.position | top-left, top-center, top-right, left, center, right, bottom-left, bottom-center, bottom-right |
| hud.monitor | active, all or a Hyprland output name. A missing name falls back to the focused output. Without monitor metadata the compositor chooses a single output. |
| hud.margin_x, hud.margin_y | 0–4096 logical pixels |
| tray.enabled | Show a native tray item when a session bus and host are available (default true). |
| keyboard.enabled, mouse.enabled | Independent booleans |
| cursor.enabled | Defaults to false. The minimal profile disables the halo unless overridden. |
| cursor.ripples | Enable click effects (default true). |
| cursor.gestures | Show small moving dots in the cursor color beside the pointer for mouse wheel scrolling, touchpad scrolling, swipes and pinches, even when the mouse panel is hidden (default true). |
| cursor.hold, cursor.hold_opacity | Button tint during press and drag. Omitted hold follows ripples for compatibility. Fill opacity 0–1 (default 0.19). |
| cursor.effect_duration | Click animation length, 1–5000 ms (default 350). |
| cursor.glow_intensity | Glow multiplier 0–2 (default 1). |
| cursor.ripple_thickness, cursor.ripple_expansion | Wave width 1–12 logical pixels (default 3) and final diameter multiplier 1–2 (default 1.53). |
| cursor.colors | Optional left, right, middle, back and forward overrides. Each accepts a theme role or quoted #RRGGBB. |
| cursor.visibility | always (default), movement or click. Movement starts on the first changed position or a press. Click ignores motion until pressed. Both follow drags until the last button is released. |
| cursor.idle_timeout | Movement delay after motion or final release, 1–60000 ms (default 1000). Duplicate positions have no effect. |
| cursor.fade_duration | Full fade time in either direction, 0–5000 ms (default 200). Zero switches immediately. Effects finish independently. |
| cursor.shape | circle (default), squircle or rhombus |
| cursor.size | Even diameter or width in logical pixels, 24–240. Defaults to 120. |
| cursor.thickness | 1–12 logical pixels, at most a quarter of the size. Defaults to 4. |
| cursor.color | Idle theme role (default primary) or quoted #RRGGBB. Button colors follow the theme. |
| cursor.glow, cursor.opacity | Boolean glow (default true) and overall opacity from 0.0 to 1.0 (default 1.0). At zero the daemon skips cursor tracking. |
| cursor.effect | ripple (two waves), pulse (expand and contract), flash (brief fill) or none (hold tint only). Requires cursor.ripples for live events. |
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

Run `hudv benchmark 10 cursor` for synthetic halo motion at 60 scheduled updates per second (1–60 seconds). It moves only the overlay. The synthetic event time is the scheduled tick. Commit time is sampled after the client queues the surface commit. Presentation requires monotonic compositor feedback. Neither workload measures physical input latency.

## Experimental cursor halo

With `hudv daemon --activity` running, use `hudv toggle cursor` in another terminal and check `hudv status`. To enable tracking at startup, set `enabled = true` under `[cursor]`. Tracking requires one seat, named wl_output v4 outputs at scale 1–2 and access to Wayland cursor-session metadata. The daemon experimentally routes one session per output (up to 16). Ambiguous ownership, rotated outputs and missing names disable tracking. Crossings, hotplug, mixed DPI and refresh rates need hardware testing. Standalone previews and diagnostics require a single output. Physical cursor buffers use the preferred surface scale. Hotspots round to the nearest logical pixel. Fractional alignment still needs hardware verification. If tracking is unavailable, the keyboard and mouse HUD can still run.

Click effects use mouse button events even when the mouse panel is hidden. Set `ripples = false`, `hold = false` and `gestures = false` for the ring alone. Movement and click modes still read buttons for visibility. The ring stays tinted while a button is held, including during a drag. The most recently pressed button still held determines the color. Each click effect stays at the latest known cursor position when the daemon processes the press. Rapid movement can offset it from the actual click. Up to four effects overlap.

With the preview daemon (`hudv daemon`), use `hudv preview cursor right` to simulate a click at a fixed point without reading devices. Choose `left` (default), `right`, `middle`, `back` or `forward`.

## Cursor preview

Run `hudv cursor-preview` for 15 seconds using the configured style. Supply a shape to override it for one run and an optional duration of 1–60 seconds.

```sh
hudv cursor-preview circle
hudv cursor-preview squircle 10
hudv cursor-preview rhombus 10
hudv cursor-preview 30
hudv cursor-preview --shape squircle --visibility movement --size 96 --thickness 3 --duration 15
hudv cursor-preview --shape rhombus --visibility click --effect pulse --opacity 0.8 --color "#60A5FA"
```

Standalone previews use metadata for positioning. Click visibility or an explicit --effect simulates one left press for 500 ms. Only the always-visible motion preview reports presentation timing. With the preview daemon, try `hudv preview cursor hold`, `drag`, `ripple`, `pulse`, `flash` or `none` at a synthetic location. Overrides last for one preview. Stop early with Ctrl+C. This standalone preview uses the same session and output checks as the diagnostic below. It leaves the system pointer visible, has an empty input region and does not open evdev. The default ring is 120 logical pixels across with 24 pixels of glow padding on each side. The preview follows cursor-session positions and submits frames on position or visual changes.

On Hyprland with Lua configuration, add this layer rule to prevent the compositor from animating the ring toward each new position. Reload Hyprland and start a new preview. The daemon halo and ripples share this namespace. Other layers keep their animation settings.

```lua
hl.layer_rule({
    name = "hudv-cursor-preview",
    match = { namespace = "^hudv-cursor-preview$" },
    no_anim = true,
})
```

The preview reports elapsed time from receiving the latest position metadata to local submission and, when available, compositor presentation. These measurements exclude physical input latency and do not measure the distance between the ring and the system pointer. Stationary intervals lower the average presentation rate.

## Cursor metadata diagnostic

Run `hudv cursor-probe 10` in an eligible Hyprland session with one seat and one unrotated output at scale 1–2. The duration is 1–60 seconds. This independent foreground diagnostic ends at the deadline or on interruption. Stop it with Ctrl+C. Daemon controls such as pause apply only to the daemon.

The probe uses Wayland cursor-session metadata without requesting desktop or cursor images, opening evdev or moving the pointer. It compares the latest output-local hotspot with Hyprland cursorpos at the start and end when available. It requires cursorpos permission. The presence of both capture managers in `hudv protocols` does not establish access. Leave WAYLAND_DEBUG unset.

Use `hudv cursor-probe 10 --compare` during motion to compare changed positions with subsequent IPC replies at most ten times per second. The reported distances include movement between observations. IPC round-trip time measures the query only. First-change time measures elapsed time from probe readiness. None measures input-to-presentation latency. The diagnostic prints aggregate statistics without coordinates and never enables the halo.

## Timing

Run `hudv benchmark 10` to warm up and `hudv benchmark 60` three times for a synthetic three-row workload. Event timing starts at the scheduled chord or repeat tick. A coalesced batch uses the earliest included event. Commit timing ends after local submission and a flush attempt. Presentation timing uses compositor feedback on CLOCK_MONOTONIC. A presented buffer can contain transparent or unchanged pixels. These numbers exclude device input and daemon policy checks.

## Arch Linux x86_64

Download the package, source archive and SHA256SUMS from the same release.
Verify both files before installing.

```sh
sha256sum -c SHA256SUMS
sudo pacman -U ./hud-visualizer-0.1.2-1-x86_64.pkg.tar.zst
```

To rebuild from a Git checkout, run the following from the repository root
with Python 3, Cargo and Arch build tools installed.

```sh
python3 packaging/source.py
cp packaging/PKGBUILD target/arch/out/
cd target/arch/out
makepkg
```

The source archive includes dependency notices generated from Cargo.lock.
When preparing a new release, update the source checksum in packaging/PKGBUILD
after regenerating the archive and test the package in a clean Arch chroot.

## License

HUD Visualizer is licensed under the [MIT License](LICENSE).
