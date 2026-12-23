# Launcher

A fast, glassy app launcher for Windows. Tap the Windows key, start typing, press Enter.

![Searching for "paint" lists the Paint apps first, then matching files and folders](docs/search.png)

**[Download the latest version](https://github.com/HadiSoufi/launcher/releases/latest)**: extract the ZIP and run `launcher.exe`. It is made for 64-bit Windows 11. To have it start with Windows, turn on **Launch on startup** in Settings.

## What it does

- **Opens with a tap of the Windows key**, or any shortcut you choose. Win+E, Win+L and the rest keep working.
- **Finds apps, files and folders** by name or by where they are. File search uses Windows Search, or [Everything](https://www.voidtools.com) 1.5 if you have it running. Everything is a separate download.
- **Lists your Steam games** with your apps.
- **Keeps favourites one key away.** Pin anything, and drag pins into the order you like.
- **Answers questions**, if you connect an AI provider.
- **Looks at home on your desktop**: blurred glass, with Windows' own colours and light or dark mode, or colours you pick.

![Pinned apps shown before anything is typed](docs/pins.png)

## Keys

| Key | What it does |
| --- | --- |
| Win | Show or hide the launcher |
| Enter | Open |
| Ctrl+Enter | Show in folder |
| Ctrl+Shift+Enter | Run as administrator |
| Ctrl+P | Pin or unpin |
| Tab | Ask AI about what you typed |
| Ctrl+, | Settings |
| Esc | Clear the search, then close |

Right-click a result to see everything you can do with it.

## AI answers

![An answer to "how many cups are in a litre?" above the search box](docs/answer.png)

Type a question and the answer appears beside your results. Click it to keep chatting.

To set it up, open **Settings > AI answers**, pick a provider and paste an API key. Anthropic, OpenAI, Gemini, OpenRouter and any OpenAI-compatible server work. Your key is kept in Windows Credential Manager, and your questions go to the provider you picked.

By default a question is sent once you pause typing. Turn off **Auto-ask AI** to send only when you press Tab, or **Show AI answers** to switch the feature off.

## If something goes wrong

- **Windows Defender blocks it.** It can mistake the launcher for `Trojan:Win32/Bearfoos.A!ml`, a guess made by machine learning. You can read the code here and [build it yourself](#building-it).
- **Results don't come from Everything.** Install Everything 1.5 (1.4 is too old) and have it running. Keep `Everything3_x64.dll` in the same folder as `launcher.exe`: it is the small library that connects to Everything, not Everything itself.

## Building it

You need [Rust](https://rustup.rs) with the Visual Studio C++ build tools.

```powershell
git clone https://github.com/HadiSoufi/launcher.git
cd launcher
cargo build --release
```

The result is `target\release\launcher.exe`. `cargo test` runs the tests, and [CLAUDE.md](CLAUDE.md) explains how the code is laid out.

## Licence

[MIT](LICENSE). File search through Everything uses [voidtools' SDK](vendor/everything-sdk3/LICENSE), also MIT.
