//! Test mode's control channel: a local TCP connection (127.0.0.1 only) that drives
//! the launcher without the OS keyboard, the mouse or window focus.
//!
//! One command per line (see `parse`). Each gets one reply line, sent only once the
//! launcher has settled (files searched, icons loaded, window resized) and that frame is
//! on screen: `ok` or `error: ...`, then `key=value` fields describing the state.

use crate::{
    shortcut::{RecordingOutcome, Shortcut},
    signal, step_times,
};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, pos2};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    str::FromStr,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};

/// How long a command may take to settle before the reply says so.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(20);

pub enum Command {
    Show,
    Hide,
    Query(String),
    /// egui input events to feed in on the next frame.
    Input(Vec<Event>),
    State,
    /// Where a click at this point (window pixels) lands, as `dismiss` sees it.
    ClickTarget { x: i32, y: i32 },
    /// Ends a recording of the launch shortcut, as the keyboard hook does.
    EndShortcutRecording(RecordingOutcome),
}

pub struct TestControl {
    pub commands: Receiver<Command>,
    pub replies: Sender<String>,
}

impl TestControl {
    /// Listens on a free local port and writes its number to `port_file`.
    pub fn spawn(port_file: &Path, wake: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        std::fs::write(port_file, listener.local_addr()?.port().to_string())?;
        let (command_tx, command_rx) = mpsc::channel();
        let (reply_tx, reply_rx) = mpsc::channel::<String>();
        std::thread::Builder::new()
            .name("test control".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    serve(stream, &command_tx, &reply_rx, &wake);
                }
            })?;
        Ok(Self { commands: command_rx, replies: reply_tx })
    }
}

fn serve(stream: TcpStream, commands: &Sender<Command>, replies: &Receiver<String>, wake: &impl Fn()) {
    let Ok(mut writer) = stream.try_clone() else { return };
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        let line = match type_all_but_last_letter(line.trim(), commands, wake) {
            Some(last_letter) => last_letter,
            None => line,
        };
        let reply = match parse(line.trim()) {
            _ if line.trim() == "step-times" => format!("ok {}", step_times::report()),
            Ok(command) => {
                step_times::start();
                let shows = matches!(command, Command::Show);
                // Drop replies left over from a timed-out command.
                while replies.try_recv().is_ok() {}
                if commands.send(command).is_err() {
                    return;
                }
                if shows { signal::wake_ui_to_show() } else { wake() }
                replies.recv_timeout(SETTLE_TIMEOUT).unwrap_or_else(|_| "error: did not settle in time".into())
            }
            Err(message) => format!("error: {message}"),
        };
        if writeln!(writer, "{reply}").is_err() {
            return;
        }
    }
}

/// `type-every MS TEXT` types TEXT a letter every MS milliseconds, as a person would:
/// without waiting for each letter's results. Returns the command for the last letter,
/// whose results are the ones timed and replied with.
fn type_all_but_last_letter(line: &str, commands: &Sender<Command>, wake: &impl Fn()) -> Option<String> {
    let (interval, text) = line.strip_prefix("type-every ")?.split_once(' ')?;
    let interval = Duration::from_millis(interval.parse().ok()?);
    let (last_at, last) = text.char_indices().next_back()?;
    for letter in text[..last_at].chars() {
        commands.send(Command::Input(vec![Event::Text(letter.to_string())])).ok()?;
        wake();
        std::thread::sleep(interval);
    }
    Some(format!("type {last}"))
}

fn parse(line: &str) -> Result<Command, String> {
    use PointerButton::{Primary, Secondary};
    let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
    let point = || numbers(rest).map(|[x, y]| pos2(x, y)).ok_or_else(|| format!("{word} needs X Y in points"));
    Ok(match word {
        "show" => Command::Show,
        "hide" => Command::Hide,
        "state" => Command::State,
        "query" => Command::Query(rest.to_string()),
        "record-shortcut" => Command::EndShortcutRecording(match rest.trim() {
            "cancel" => RecordingOutcome::Cancelled,
            text => RecordingOutcome::Recorded(Shortcut::try_from(text.to_string())?),
        }),
        "type" => Command::Input(vec![Event::Text(rest.to_string())]),
        "key" => Command::Input(key_events(rest)?),
        "click" => Command::Input(pointer_events(point()?, Primary, &[true, false])),
        "right-click" => Command::Input(pointer_events(point()?, Secondary, &[true, false])),
        "press" => Command::Input(pointer_events(point()?, Primary, &[true])),
        "release" => Command::Input(pointer_events(point()?, Primary, &[false])),
        "move" => Command::Input(vec![Event::PointerMoved(point()?)]),
        "scroll" => {
            let [x, y, down] = numbers(rest).ok_or("scroll needs X Y in points and how far down, in points")?;
            Command::Input(vec![
                Event::PointerMoved(pos2(x, y)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    // The content moves up as the page scrolls down.
                    delta: egui::vec2(0.0, -down),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                },
            ])
        }
        "click-target" => {
            let [x, y] = numbers(rest).ok_or("click-target needs X Y in window pixels")?;
            Command::ClickTarget { x, y }
        }
        _ => return Err(format!("unknown command {word:?}")),
    })
}

/// The first `N` words of `text` as numbers.
fn numbers<T: FromStr, const N: usize>(text: &str) -> Option<[T; N]> {
    let numbers: Vec<T> = text.split_whitespace().take(N).map(|word| word.parse().ok()).collect::<Option<_>>()?;
    numbers.try_into().ok()
}

fn key_events(chord: &str) -> Result<Vec<Event>, String> {
    let mut modifiers = Modifiers::NONE;
    let mut key = None;
    for part in chord.split('+') {
        match part {
            // egui-winit sets `command` with Ctrl on Windows; text fields read it.
            "ctrl" => modifiers = modifiers | Modifiers::CTRL | Modifiers::COMMAND,
            "shift" => modifiers = modifiers | Modifiers::SHIFT,
            "alt" => modifiers = modifiers | Modifiers::ALT,
            "comma" => key = Some(Key::Comma),
            name => key = Some(Key::from_name(name).or_else(|| Key::from_name(&capitalised(name))).ok_or(format!("unknown key {name:?}"))?),
        }
    }
    let key = key.ok_or("no key in chord")?;
    let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
    Ok(vec![event(true), event(false)])
}

/// `down` → `Down`, so lowercase names match egui's (`ArrowDown` also has the name `Down`).
fn capitalised(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// The pointer moving to `position`, then `button` pressed or released in turn.
fn pointer_events(position: Pos2, button: PointerButton, presses: &[bool]) -> Vec<Event> {
    let button_events = presses.iter().map(|&pressed| Event::PointerButton { pos: position, button, pressed, modifiers: Modifiers::NONE });
    std::iter::once(Event::PointerMoved(position)).chain(button_events).collect()
}
