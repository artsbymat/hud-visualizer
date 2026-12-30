mod activity;
mod benchmark;
mod config;
mod cursor;
mod cursor_preview;
mod cursor_probe;
mod daemon;
mod desktop;
mod history;
mod input;
mod layout;
mod motion;
mod panels;
mod pointer;
mod position;
mod render;
mod session;
mod spotlight;
mod surface;
mod theme;
mod touchpad;
mod tray;
use std::{
    env,
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    thread::sleep,
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Point = (i32, i32);

fn position() -> Result<Point> {
    let path = format!(
        "{}/hypr/{}/.socket.sock",
        env::var("XDG_RUNTIME_DIR")?,
        env::var("HYPRLAND_INSTANCE_SIGNATURE")?
    );
    let mut s = UnixStream::connect(path)?;
    let timeout = Some(Duration::from_millis(100));
    s.set_read_timeout(timeout)?;
    s.set_write_timeout(timeout)?;
    s.write_all(b"/cursorpos")?;
    let mut response = String::new();
    s.take(128).read_to_string(&mut response)?;
    parse_position(&response)
}

fn parse_position(response: &str) -> Result<Point> {
    let (x, y) = response.trim().split_once(',').ok_or("invalid position")?;
    Ok((x.trim().parse()?, y.trim().parse()?))
}

fn main() -> Result<()> {
    let arguments: Vec<_> = env::args().skip(1).collect();
    if arguments.first().is_some_and(|s| s == "benchmark") {
        let seconds = arguments
            .get(1)
            .ok_or("usage: hudv benchmark <seconds>")?
            .parse()?;
        return match &arguments[2..] {
            [] => benchmark::run(seconds),
            [name] if name == "cursor" => benchmark::cursor(seconds),
            _ => Err("usage: hudv benchmark <seconds> [cursor]".into()),
        };
    }
    if !matches!(
        arguments.first().map(String::as_str),
        Some("idle" | "follow" | "load" | "hotplug")
    ) {
        return daemon::run(&arguments);
    }
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("hotplug") => input::hotplug(),
        Some(mode @ ("idle" | "load" | "follow")) => {
            let seconds = args.next().as_deref().unwrap_or("10").parse::<u64>()?;
            if !(1..=190).contains(&seconds) {
                return Err("expected 1..190 seconds".into());
            }
            let mut halo = surface::Halo::new()?;
            let mut last = position()?;
            halo.place(last)?;
            println!("mapped");
            let start = Instant::now();
            let mut queries = Vec::new();
            let mut commits = 0;
            let mut clicks = 0;
            let mut wheel = 0;
            let mut devices = if mode == "follow" {
                input::pointers()?
            } else {
                vec![]
            };
            while start.elapsed() < Duration::from_secs(seconds) {
                if mode == "idle" {
                    sleep(Duration::from_secs(seconds));
                    break;
                }
                if mode == "follow" {
                    let remaining = Duration::from_secs(seconds).saturating_sub(start.elapsed());
                    let activity = input::hints(&mut devices, remaining)?;
                    clicks += activity.presses;
                    wheel += activity.wheel_records;
                    if !activity.motion && activity.presses == 0 {
                        continue;
                    }
                }
                let before = Instant::now();
                let p = position()?;
                queries.push(before.elapsed().as_micros());
                if p != last {
                    halo.place(p)?;
                    last = p;
                    commits += 1;
                }
                sleep(Duration::from_nanos(16_666_667).saturating_sub(before.elapsed()));
            }
            queries.sort_unstable();
            println!(
                "post-start requests={} moves={commits} clicks={clicks} wheel_records={wheel}",
                queries.len()
            );
            if !queries.is_empty() {
                println!(
                    "IPC us p50={} p95={} max={}",
                    queries[queries.len() / 2],
                    queries[(queries.len() * 95).div_ceil(100) - 1],
                    queries[queries.len() - 1]
                );
            }
            Ok(())
        }
        _ => Err(io::Error::other("usage: hudv hotplug | idle|load|follow [seconds]").into()),
    }
}

#[test]
fn cursor_reply() -> Result<()> {
    assert_eq!(parse_position(" -125, 512\n")?, (-125, 512));
    for invalid in ["", "error", "10,", "0,2,3", "99999999999,0"] {
        assert!(parse_position(invalid).is_err());
    }
    Ok(())
}
