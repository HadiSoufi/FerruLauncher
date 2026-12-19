//! Test mode's control channel: a local TCP connection (127.0.0.1 only) that drives
//! the launcher without the OS keyboard, the mouse or window focus.
//!
//! One command per line. Each gets one reply line, sent only once the launcher has
//! settled (files searched, icons loaded, window resized) and that frame is on
//! screen, so the reply is the moment to take a screenshot.
//!
//! Commands:
//!   show | hide                 show or hide the window (without activating it)
//!   query TEXT                  replace the search text
//!   type TEXT                   type TEXT into whatever has egui focus
//!   key CHORD                   press and release a key, e.g. `down`, `enter`, `ctrl+p`, `ctrl+comma`
//!   click X Y | right-click X Y click at a point, in points from the window's top-left
//!   state                       reply at once, without waiting to settle
//!   record-shortcut SHORTCUT    end a recording of the launch shortcut as the keyboard
//!                               hook would, with SHORTCUT ("Win", "Ctrl+Shift+K") or
//!                               `cancel` (Esc); test mode has no keyboard hook
//!
//! Reply: `ok` or `error: ...`, then `key=value` fields describing the state.

use crate::shortcut::{RecordingOutcome, Shortcut};
use eframe::egui::{self, Key, Modifiers, PointerButton, pos2};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::Path,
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
    Input(Vec<egui::Event>),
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
        let reply = match parse(line.trim()) {
            Ok(command) => {
                // Drop replies left over from a timed-out command.
                while replies.try_recv().is_ok() {}
                if commands.send(command).is_err() {
                    return;
                }
                wake();
                replies.recv_timeout(SETTLE_TIMEOUT).unwrap_or_else(|_| "error: did not settle in time".into())
            }
            Err(message) => format!("error: {message}"),
        };
        if writeln!(writer, "{reply}").is_err() {
            return;
        }
    }
}

fn parse(line: &str) -> Result<Command, String> {
    let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
    match word {
        "show" => Ok(Command::Show),
        "hide" => Ok(Command::Hide),
        "state" => Ok(Command::State),
        "query" => Ok(Command::Query(rest.to_string())),
        "record-shortcut" => match rest.trim() {
            "cancel" => Ok(Command::EndShortcutRecording(RecordingOutcome::Cancelled)),
            text => Shortcut::try_from(text.to_string()).map(|s| Command::EndShortcutRecording(RecordingOutcome::Recorded(s))),
        },
        "type" => Ok(Command::Input(vec![egui::Event::Text(rest.to_string())])),
        "key" => key_events(rest).map(Command::Input),
        "click" | "right-click" => {
            let button = if word == "click" { PointerButton::Primary } else { PointerButton::Secondary };
            let mut numbers = rest.split_whitespace().map(str::parse::<f32>);
            match (numbers.next(), numbers.next()) {
                (Some(Ok(x)), Some(Ok(y))) => Ok(Command::Input(click_events(pos2(x, y), button))),
                _ => Err(format!("{word} needs X Y in points")),
            }
        }
        "press" | "release" => {
            let pressed = word == "press";
            let mut numbers = rest.split_whitespace().map(str::parse::<f32>);
            match (numbers.next(), numbers.next()) {
                (Some(Ok(x)), Some(Ok(y))) => {
                    let pos = pos2(x, y);
                    let button = egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
                    Ok(Command::Input(vec![egui::Event::PointerMoved(pos), button]))
                }
                _ => Err(format!("{word} needs X Y in points")),
            }
        }
        "move" => {
            let mut numbers = rest.split_whitespace().map(str::parse::<f32>);
            match (numbers.next(), numbers.next()) {
                (Some(Ok(x)), Some(Ok(y))) => Ok(Command::Input(vec![egui::Event::PointerMoved(pos2(x, y))])),
                _ => Err("move needs X Y in points".to_string()),
            }
        }
        "scroll" => {
            let mut numbers = rest.split_whitespace().map(str::parse::<f32>);
            match (numbers.next(), numbers.next(), numbers.next()) {
                (Some(Ok(x)), Some(Ok(y)), Some(Ok(down))) => Ok(Command::Input(vec![
                    egui::Event::PointerMoved(pos2(x, y)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        // The content moves up as the page scrolls down.
                        delta: egui::vec2(0.0, -down),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                        modifiers: egui::Modifiers::NONE,
                    },
                ])),
                _ => Err("scroll needs X Y in points and how far down, in points".to_string()),
            }
        }
        "click-target" => {
            let mut numbers = rest.split_whitespace().map(str::parse::<i32>);
            match (numbers.next(), numbers.next()) {
                (Some(Ok(x)), Some(Ok(y))) => Ok(Command::ClickTarget { x, y }),
                _ => Err("click-target needs X Y in window pixels".to_string()),
            }
        }
        _ => Err(format!("unknown command {word:?}")),
    }
}

fn key_events(chord: &str) -> Result<Vec<egui::Event>, String> {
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
    let event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
    Ok(vec![event(true), event(false)])
}

/// `down` → `Down`, so lowercase names match egui's (`ArrowDown` also has the name `Down`).
fn capitalised(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn click_events(position: egui::Pos2, button: PointerButton) -> Vec<egui::Event> {
    let press = |pressed| egui::Event::PointerButton { pos: position, button, pressed, modifiers: Modifiers::NONE };
    vec![egui::Event::PointerMoved(position), press(true), press(false)]
}
