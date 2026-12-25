# FerruLauncher

A fast, glassy app launcher for Windows, inspired by apps like Flow Launcher and PowerToys Run. It was designed as a faster, more reliable replacement for the Start Menu.

**[Download the latest version](https://github.com/HadiSoufi/FerruLauncher/releases/latest)**, extract it and run `ferrulauncher.exe`.

![Searching for "paint" lists the Paint apps first, then matching files and folders](docs/search.png)

## Raison d'etre

The Start Menu sucks, for a lot of reasons, but my main gripe with it is that it sucks at searching your PC. Results are disorganized or inaccurate, often missing obvious things, and it's ridiculously slow. So, I wanted to replace it, and, after trying a few options, I settled on Flow Launcher.

That worked well for a while- it can hook into the Windows key (unlike most launchers) and it connects with Everything Search, which is phenomenal. But, as time went on, I started to notice some issues. Flow is noticeably slow and unresponsive, there are little inconsistencies in the UI/UX, and the Windows key hook is a little dodgy.

So, this is my solution. Written in Rust for maximum performance, with specialized code that can totally block the Windows key from opening the Start Menu. It still has the features I loved from Flow, like Everything integration and pins, plus a fresh, modern UI and a few little quality of life improvements for myself.

## Features

- **Incredible Speed:** Written in Rust for maximum responsiveness
- **Fully replaces the Start Menu:** If you bind Win as the launch key, you can optionally suppress the Start Menu entirely
- **Fast, complete searches:** Connects with Everything Search for best-in-class searches, or use Windows' built-in indexing
- **Sort your way:** Order results by relevance, name, date modified, type, or size
- **Steam integration:** So you can skip Steam and launch your games
- **AI integration:** Link your Anthropic, OpenAI, Google, or OpenRouter account and get quick answers inside of FerruLauncher
- **Looks at home on your desktop**: blurred glass, with Windows colors, light or dark mode, or colors you pick.

![Pinned apps shown before anything is typed](docs/pins.png)

## Keys

| Key | Function |
| --- | --- |
| Win | Default launcher hotkey |
| Enter | Open |
| Ctrl+Enter | Show in folder |
| Ctrl+Shift+Enter | Run as administrator |
| Ctrl+P | Pin or unpin |
| Ctrl+S | Change the sort order |
| Tab | Forward search to AI |
| Ctrl+, | Settings |
| Esc | Clear the search, then exit |

## Building it

You need [Rust](https://rustup.rs) with the Visual Studio C++ build tools.

```powershell
git clone https://github.com/HadiSoufi/FerruLauncher.git
cd FerruLauncher
cargo build --release
```

The result is `target\release\ferrulauncher.exe`. `cargo test` runs the tests, and [CLAUDE.md](CLAUDE.md) explains how the code is laid out.

## Licence

[MIT](LICENSE). File search through Everything uses [voidtools' SDK](vendor/everything-sdk3/LICENSE), also MIT.
