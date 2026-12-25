<div align="center">

<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/lockup-horizontal-on-dark.svg">
    <img src="assets/brand/lockup-horizontal-on-light.svg" alt="SuiDock" width="400">
  </picture>
</h1>

### A liquid-glass dock that replaces the Windows taskbar

![Platform](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4?style=for-the-badge)
![Rust](https://img.shields.io/badge/Native-Rust-B7410E?style=for-the-badge&logo=rust&logoColor=white)
![Widgets](https://img.shields.io/badge/Widgets-46-1C90F3?style=for-the-badge)
![License](https://img.shields.io/badge/License-MIT-3DA639?style=for-the-badge)

[**Features**](#-features) · [**Widgets**](#-widgets) · [**Installation**](#-installation) · [**Quick start**](#-quick-start) · [**Privacy**](#-privacy)

</div>

<p align="center">
  <img src="assets/media/suidock-showcase.gif" alt="Animated SuiDock showcase: the glass dock, its widgets, the Command Bar, dock styles and the music pulse" width="100%">
</p>

<p align="center">
  SuiDock swaps the Windows taskbar for a dock of widgets on glass capsules that bend and refract your wallpaper.<br>
  It's a small native app, with <b>no browser engine and no account</b>, and your data stays on your PC.
</p>

## ✨ Features

<table>
<tr>
<td width="50%" valign="top">

### 🪟 Taskbar replacement
Hides the Windows taskbar while it runs and gives it back on quit, after a crash, or with <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Alt</kbd>+<kbd>F12</kbd>. Maximized windows stop at the dock.

</td>
<td width="50%" valign="top">

### 🚀 Apps
Pinned and running apps with live previews on hover, recent files on right-click, and drag-and-drop to open files. Hover effects: magnify, lift, wave, jelly or tilt.

</td>
</tr>
<tr>
<td valign="top">

### ⌨️ Command Bar
<kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>Space</kbd> searches apps, Settings, files, open windows, clipboard history, bookmarks and more. It also does maths and dates, runs system commands and changes dock settings.

</td>
<td valign="top">

### 🎵 Music pulse
The dock's outline lights up with your sound, with **12 styles**, **15 presets**, cover-art colours and a live preview. It's off until you switch it on.

</td>
</tr>
<tr>
<td valign="top">

### 💎 Make it yours
**Liquid Glass**, **Midnight**, **Black** and **White** styles. **Floating**, **Docked** or **Flat** shapes. Three sizes, top or bottom edge, and light, dark or system theme.

</td>
<td valign="top">

### 🖥️ Every monitor
One dock per monitor, each showing the apps on that screen. Reserve space, auto-hide, or shrink the dock to a minimal line until you point at it.

</td>
</tr>
<tr>
<td valign="top">

### 🔔 System tray
Your tray icons in a tidy grid, with favourites pinned to the dock.

</td>
<td valign="top">

### 🎹 Keyboard friendly
<kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>D</kbd> focuses the dock. Arrows move, <kbd>Enter</kbd> opens and <kbd>Esc</kbd> goes back.

</td>
</tr>
</table>

Optional animations and glass effects live in **Customize → Effects**. Turning off the Windows *Animation effects* setting stops the animations.

## 🧩 Widgets

**46 widgets in seven groups.** Add them from **Customize → Widgets**, or drag them straight onto any dock.

| Group | Widgets |
|---|---|
| **Shell** | Start · Apps · Show desktop · Notifications · System tray · Pinned tray apps · Virtual desktops · Command Bar · SuiDock update |
| **Monitors** | CPU · Memory · Network · Storage · Temperature |
| **Controls** | Battery · Wi-Fi · Bluetooth · Airplane mode · Mobile hotspot · Brightness · Dark mode · Do not disturb · Keyboard language · Touch keyboard |
| **Audio** | Volume · Audio output · Microphone · Now playing |
| **Time** | Clock with calendar · World clocks · Sunrise and sunset · Pomodoro · Timer · Stopwatch · Screen time · Day timeline |
| **Productivity** | Todos · Notes · Commands · Clipboard history · AI limits |
| **Files** | Downloads · Screenshots · Recent files · Folder stack · Recycle Bin |

## 📦 Installation

Run `SuiDock.exe`. To open it when you sign in, turn on **Start with Windows** in Customize.

**Requirements:** Windows 10 or 11.

## 🚀 Quick start

| To do this | Do this |
|---|---|
| Open the Command Bar | <kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>Space</kbd> (change it in *Customize → Command Bar*) |
| Open the dock menu | Right-click the dock, or <kbd>Shift</kbd>+right-click anywhere on it, including widgets and apps |
| Customize the dock | Choose *Customize dock...* in the dock menu |
| Move a widget | Drag it to the left, centre or right of the dock (<kbd>Esc</kbd> cancels a drag from Customize) |
| Focus the dock | <kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>D</kbd> |
| Quit | *Customize → General → Quit and restore taskbar* |

> [!TIP]
> If the Windows taskbar ever stays hidden, press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Alt</kbd>+<kbd>F12</kbd> or run `SuiDock.exe --restore`.

<details>
<summary><b>Command Bar tips</b></summary>

<br>

- <kbd>Enter</kbd> runs the selected row.
- <kbd>Ctrl</kbd>+<kbd>K</kbd> lists more actions, <kbd>Ctrl</kbd>+<kbd>P</kbd> (or the pin button on a row) pins it, and <kbd>Ctrl</kbd>+<kbd>D</kbd> shows details.
- With nothing typed, pins come first, then what you opened lately. <kbd>Ctrl</kbd>+<kbd>1</kbd> to <kbd>9</kbd> run the first nine pins; drag a pin or press <kbd>Ctrl</kbd>+<kbd>↑</kbd><kbd>↓</kbd> to reorder it; <kbd>Ctrl</kbd>+<kbd>Delete</kbd> removes a recent row.
- <kbd>Esc</kbd> clears, goes back, then closes.
- Prefixes search one kind of thing:

| Prefix | Searches | Prefix | Searches |
|---|---|---|---|
| `=` | Calculator | `??` | The web |
| `)` | Time and dates | `file ` | Files |
| `>` | Commands | `clip ` | Clipboard history |
| `<` | Open windows | `bm ` | Bookmarks |
| `:` | Registry | `svc ` | Services |
| `$` | Settings | `rdp ` | Remote Desktop hosts |
| `script ` | Your own commands | | |

- Add your own commands as `.json` files in `%APPDATA%\SuiDock\commands`, one per file:

```json
{ "name": "Deploy", "command": "pwsh.exe", "args": "-File deploy.ps1 {arg}" }
```

</details>

## 🔒 Privacy

- **Your data stays on your PC.** Settings, notes, todos, screen time (the last month), calendar events and the Command Bar's history, pins, bookmarks and script commands are kept in `%APPDATA%\SuiDock`.
- **SuiDock itself downloads only updates, and SuiNotch if you ask.** The *Download* button in **Customize → About** gets SuiNotch's latest installer and runs its setup. For updates, it checks GitHub Releases shortly after launch and every few hours. By default it only tells you about a new version, and installs it when you choose. In **Customize → Updates**, choose *Automatic* to install once the PC has been idle for 10 minutes, or *Off* to stop the background checks.
- **AI limits stay off until you connect them**, or switch on *Connect automatically* in its panel. The widget runs the Claude Code, Codex or Antigravity CLI you're signed in to, and that tool goes online as usual. SuiDock reads no sign-in tokens and keeps only percentages, reset times and the plan name.
- **Links open only when you choose them.** Web searches and links open in your browser.
- **The Now playing visualizer only listens if you ask.** It moves to made-up levels unless you turn on *React to real sound*, which is off by default and reads levels the same way as the music pulse, only while a track is playing and not while the PC is locked or a fullscreen app is open. Importing a settings file never turns it on.
- **The music pulse reads only how loud your audio is.** Reacting to bass, treble or a spectrum is optional and off by default. Those choices capture all audio played on that output, calls included, while the pulse or its preview is in use. The sound is analysed in memory and never saved or sent.

## 🙏 Credits

Icons are [Material Symbols](https://fonts.google.com/icons) by Google, under the Apache License 2.0. See [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).

## 📄 License

[MIT](LICENSE)
