# Claude in rbxport

This fork of [rbxport](https://github.com/chrisle/rbxport) adds a chat panel that talks to **your own Claude**: the [Claude Code](https://claude.com/claude-code) app on your computer, with your own sign-in. The fork has no API key, no account and no server of its own. It is unofficial, and not affiliated with rbxport, AlphaTheta or Anthropic.

Ask things like "make a playlist of 140-145 BPM techno I rated 4 stars", "add hot cues to the selected tracks from their phrases", or "check the downbeats on these".

## What you need

- Windows 10 or 11. The panel's tools do not run on macOS or Linux.
- [Claude Code](https://claude.com/claude-code). Run `claude` once in a terminal and sign in. Usage counts toward your own Claude plan.
- [Python 3.13](https://www.python.org/downloads/) or [uv](https://docs.astral.sh/uv/).
- Only to build it yourself: Rust, Node 24, and either the MSVC build tools with Strawberry Perl, or GNU Rust with MinGW GCC.

## Download and run

1. Get the zip from [Releases](https://github.com/fluxcnc/rbxport/releases/latest) and extract all of it.
2. Double-click `setup.cmd`. It downloads the Python packages the panel needs.
3. Open `rbxport.exe`, and click the speech bubble at the right edge of the track browser.

The programs are not signed, so Windows may warn you the first time. After moving the folder, delete `claude-tools\.venv` and run `setup.cmd` again. An installed copy of rbxport is left alone, but both open the same library, so use one at a time.

The downbeat tools need one more step, a PyTorch download of up to a few gigabytes. In the extracted folder:

```powershell
powershell -ExecutionPolicy Bypass -File claude-tools\setup.ps1 -Downbeat
```

## Build it yourself

```powershell
git clone https://github.com/fluxcnc/rbxport.git
cd rbxport
powershell -ExecutionPolicy Bypass -File claude\build.ps1
.\claude-build\rbxport.exe
```

`claude\package.ps1` packs the result into a zip. Share the zip that the **Claude panel build** workflow makes rather than your own: Rust programs contain folder paths, including your Windows user name.

## Choosing a model

The menu at the top of the panel picks Opus, Sonnet, Haiku or Fable, each the newest version Claude Code offers. **Default** uses your Claude Code setting. A change applies from your next message, in the same chat, and is remembered. Some models need a certain plan or extra usage credits; Claude Code says so if yours does not include one.

## Your library is safe by default

- **Allow edits** is off each time the app starts. While it is off, every change is refused, and Claude can only read and preview.
- Changes are previewed first, and the database is backed up to `%LOCALAPPDATA%\rbxport-mcp\backups` before a write.
- Claude gets only the tools in `server.py`: no shell, no general file access and no web.
- **What leaves your computer:** your messages, the selected track IDs, the open playlist's name, and whatever library details the tools return go to Anthropic through Claude Code. Audio is analyzed on your computer and is not sent.

Keep your own backup of your rekordbox library too. This writes to it.

## What Claude can do

| Area | Tools |
| --- | --- |
| Search and metadata | Find tracks; edit title, artist, album, genre, label, key, year, color, comment and rating |
| Playlists | Create, rename, move, reorder, fill and delete playlists and smart playlists |
| My Tags | Create, arrange and assign |
| Cues and loops | Create, edit and delete in bulk; hot cues from phrase analysis |
| Beat grids | Check where beat 1 falls, and move it |
| USB | Preview and export a playlist |

Phrase hot cues need tracks that rekordbox analyzed with PHRASE on; rbxport cannot create phrases.

## How it works

`src/views/claude` is the panel. `src-tauri/src/claude_chat.rs` finds `claude.exe` on the `PATH` or in `%USERPROFILE%\.local\bin`, and starts it for each message with `server.py` as its only MCP server. `server.py` calls `rbx_bridge.exe` (`crates/rbx-bridge`), which uses rbxport's own crates to read and write the library.

If your Claude Code or Python is somewhere else, put a `claude-chat.json` beside `rbxport.exe`. Every entry is optional:

```json
{ "claude": "C:\\path\\claude.exe", "python": "C:\\path\\python.exe", "server": "C:\\path\\server.py" }
```

## Troubleshooting

| Message | Fix |
| --- | --- |
| Claude Code was not found | Install Claude Code and restart rbxport. An npm install only provides `claude.cmd`; use the native installer, or name `claude.exe` in `claude-chat.json`. |
| Tools are not set up yet | Run `setup.cmd`, or `claude-tools\setup.ps1`. |
| Please run /login | Run `claude` in a terminal and sign in. |
| Edits are off | Tick **Allow edits** below the message box. |

## License

GPL-2.0-or-later, like rbxport. See [LICENSE](../LICENSE). If you share a build, share its source under the same terms. The downbeat detector, [Beat This!](https://github.com/CPJKU/beat_this), is downloaded separately under its own license.
