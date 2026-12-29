use super::Result;
use evdev::{
    uinput::VirtualDevice, AttributeSet, Device, EventSummary as E, InputEvent, KeyCode as K,
    RelativeAxisCode as R,
};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use std::{
    fs::{self, File},
    io,
    path::Path,
    thread::sleep,
    time::Duration,
};
pub(crate) fn open(path: &Path) -> io::Result<Device> {
    let d = Device::try_from(File::open(path)?)?;
    d.set_nonblocking(true)?;
    Ok(d)
}
pub fn hotplug() -> Result<()> {
    let keys = AttributeSet::from_iter([K::KEY_F24]);
    let mut v = VirtualDevice::builder()?
        .name("hudv probe")
        .with_keys(&keys)?
        .build()?;
    let path = v
        .enumerate_dev_nodes_blocking()?
        .next()
        .ok_or("missing virtual node")??;
    let mut reader = None;
    for _ in 0..100 {
        match open(&path) {
            Ok(d) => {
                reader = Some(d);
                break;
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    }
    let mut d = reader.ok_or("cannot access virtual device")?;
    if !d.supported_keys().is_some_and(|k| k.contains(K::KEY_F24)) {
        return Err("missing capability".into());
    }
    drop(v);
    for _ in 0..100 {
        if !path.exists()
            && d.fetch_events()
                .is_err_and(|e| e.raw_os_error() == Some(rustix::io::Errno::NODEV.raw_os_error()))
        {
            println!("virtual attach, capability and removal confirmed");
            return Ok(());
        }
        sleep(Duration::from_millis(10))
    }
    Err("removal unconfirmed".into())
}
pub fn pointers() -> Result<Vec<Device>> {
    let mut devices = vec![];
    for entry in fs::read_dir("/dev/input")? {
        let entry = entry?;
        if !entry.file_name().as_encoded_bytes().starts_with(b"event") {
            continue;
        }
        let d = open(&entry.path())?;
        if d.supported_keys()
            .is_some_and(|k| k.contains(K::BTN_LEFT) && !k.contains(K::KEY_A))
        {
            devices.push(d)
        }
    }
    if devices.is_empty() {
        return Err("no pointers".into());
    }
    Ok(devices)
}
#[derive(PartialEq, Debug)]
enum Hint {
    Motion,
    Key,
    Button(i32),
    Wheel(i32),
    Other,
}
fn classify(e: InputEvent) -> Hint {
    match e.destructure() {
        E::RelativeAxis(_, R::REL_X | R::REL_Y, _) | E::AbsoluteAxis(..) => Hint::Motion,
        E::RelativeAxis(
            _,
            R::REL_WHEEL | R::REL_HWHEEL | R::REL_WHEEL_HI_RES | R::REL_HWHEEL_HI_RES,
            v,
        ) => Hint::Wheel(v),
        E::Key(_, K::BTN_LEFT | K::BTN_RIGHT | K::BTN_MIDDLE | K::BTN_EXTRA | K::BTN_SIDE, v) => {
            Hint::Button(v)
        }
        E::Key(_, k, _) if k.0 < 256 => Hint::Key,
        _ => Hint::Other,
    }
}
#[derive(Default)]
pub struct Activity {
    pub motion: bool,
    pub presses: usize,
    pub wheel_records: usize,
}

pub fn hints(devices: &mut [Device], remaining: Duration) -> Result<Activity> {
    let mut fds: Vec<_> = devices
        .iter()
        .map(|d| PollFd::new(d, PollFlags::IN))
        .collect();
    let timeout = Timespec::try_from(remaining)?;
    let mut activity = Activity::default();
    if poll(&mut fds, Some(&timeout))? == 0 {
        return Ok(activity);
    }
    for d in devices {
        match d.fetch_events() {
            Ok(events) => {
                for event in events {
                    match classify(event) {
                        Hint::Motion => activity.motion = true,
                        Hint::Button(1) => activity.presses += 1,
                        Hint::Wheel(_) => activity.wheel_records += 1,
                        _ => (),
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(activity)
}
#[test]
fn synthetic() {
    for (t, c, v, h) in [
        (1, 30, 1, Hint::Key),
        (1, 272, 1, Hint::Button(1)),
        (1, 272, 0, Hint::Button(0)),
        (2, 8, -1, Hint::Wheel(-1)),
        (2, 12, 60, Hint::Wheel(60)),
        (2, 0, 2, Hint::Motion),
    ] {
        assert_eq!(classify(InputEvent::new(t, c, v)), h)
    }
}
#[test]
fn denied() -> io::Result<()> {
    let path = std::env::temp_dir().join(format!("hudv-denied-{}", std::process::id()));
    use std::os::unix::fs::OpenOptionsExt;
    let _file = File::options()
        .create_new(true)
        .write(true)
        .mode(0o000)
        .open(&path)?;
    let result = open(&path);
    fs::remove_file(path)?;
    assert!(result.is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied));
    Ok(())
}
