# Changelog

## 0.1.7 (in development)

## 0.1.6 (2026-12-25)

### Added

- **Automatic sunrise and sunset location** (*Sunrise & sunset settings > Location*): from Windows location, or your time zone's main city when Windows gives none. New setups start on Automatic; saved coordinates stay as they were.
- **Cycling world clock** (*World clocks settings > Style > Cycle*): one city at a time, with a day or night icon and +1d / -1d when the date differs there. It changes every 5, 10, 30 or 60 seconds (10 to start); hover to hold it, scroll to step through.
- **Vertical Temperature** (*Temperature settings > Layout*): the widget stacks its reading under the icon, sparkline, bar or ring, and the pop-out shows an upright gauge with a mark at the peak.
- **Temperature icon** (*Temperature* widget settings): the icon follows the hardware being read (graphics card, drive or system zone), or pick one of 10 icons or your own image, animated ones included.
- **Temperature sources** (*Temperature* widget): read your graphics card or any drive that reports a temperature, chosen in the widget's settings, with no admin rights or extra software. *Auto* takes the graphics card first. The widget used to need admin rights and stayed hidden without them. The CPU's own sensor still needs a driver and is not read.
- **Virtual desktop manager** (*Virtual desktops* widget): a manage button on the widget and a pencil in its popup let you give each desktop a name and icon, or close it (click twice; its windows move to a neighbor). The names and icons are SuiDock's own: Windows keeps its names. New *Tiles* style that switches with one click and *Icon* style, a vertical layout, 12 widget icons or your own picture, and middle-click for Task View.
- **Named timers and alarms** (*Timer*): run up to 10 timers at once, name them, repeat or snooze them, and set an alarm for a time of day. The new popup is in the right-click menu, or on a left click if you choose so. In the Command Bar, type `timer 10m tea` or `timer at 16:30`.
- **Alert cards**: timers, reminders and warnings show a card beside the dock with a sound, *Snooze* and other actions. Choose the sound and what happens during fullscreen apps in *Customize > General > Alerts*.
- **Pomodoro history** (*Pomodoro popup*): the week's rounds, your streak and an optional daily goal.
- **Stopwatch laps** (*Stopwatch popup*): laps are kept, the fastest and slowest are marked, and the list can be copied.
- **Volume mixer** (*Volume and Microphone popups*): set the volume of each app and switch the sound device. The microphone has its own popup with a level meter.
- **Todos with due times** (*Todos*): give a todo a due time, a priority and a repeat, edit it in place, and get a reminder you can mark done or snooze. Type `call Sam tomorrow 9am` or `pay rent monthly on the 1st` and it is set up for you. New settings: sort order, when to remind, and showing how many are due on the dock.
- **Your own events** (*Calendar popup*): add, edit and delete events, with repeats and reminders. Reminders for Teams, Zoom, Google Meet and Webex links have a *Join* button.
- **Next event on the clock** (*Clock settings*, off by default): shows what comes next beside the time.
- **Battery popup** (*Battery right-click menu*, or a left click if you choose so): time left, charge rate, health and a graph of the level. Optional low battery alert and charge limit reminder.
- **Bluetooth actions** (*Bluetooth popup*): click a device to connect or disconnect audio devices, play sound on them, rename a device in SuiDock or hide it. Optional low battery alert.
- **AI limits alert and pace** (*AI limits*): an optional alert at 75, 90 or 95% used, and the tooltip says when a limit would run out at your current pace.
- **Best paired with SuiNotch** (*Customize > About*): a link to [SuiNotch](https://github.com/giran03/SuiNotch), and a *Download* button that gets its latest installer, checks it, runs its setup and deletes the installer once setup closes.
- **Sign in to Claude from the panel** (*AI limits popup*): when Claude Code is installed but not signed in, a *Sign in* button opens your browser and finishes by itself, with no terminal. If the browser shows a code instead, paste it into the panel (opening the browser closes it: click the widget again). *Cancel* stops the attempt, which also ends by itself after 10 minutes. Claude Code does the sign-in and keeps the token; SuiDock never stores it.
- **Bluetooth devices and battery** (*Bluetooth widget*): a left click opens the list of paired devices with their connection state and battery level, and the dock icon shows when something is connected, with its battery level and optionally its name. New settings cover the left and middle click, the low-battery color, the device list and an airplane-mode button. A left click used to switch Bluetooth on or off: middle-click does that now, or set *Left click* to *Switch on/off*.
- **Undo** (*Todos, Clipboard, Commands*): after deleting or clearing, an *Undo* button (or Ctrl+Z) brings the entries back while the popup is open.
- **Pin to the Command Bar** (*Apps right-click menu, tray icon menu with Shift+right-click*): pins an app to the Command Bar's home page, or takes it off again.
- **Undo last reset or import** (*Customize > Advanced > Reset*): SuiDock keeps your settings before a factory reset or an import, so you can go back to them. Accounts, audio capture and saved clipboard text that you switched off meanwhile stay off.
- **Vertical Storage** (*Storage settings > Layout*): the widget stacks its reading under the icon, ring or bar, and the pop-out shows the drives side by side with upright bars.
- **Pomodoro styles** (*Pomodoro settings*): pick the button (ring, solid, tile or icon), the time (mono, plain, large, 2-line or flip cards), the color and a vertical layout, and hide the round dots. *Tomato* and *Text* color the whole widget, over the synced accent and the widget style colors.
- **Timer and Stopwatch styles** (*their settings*): the same button, time, color and vertical layout choices as Pomodoro, and the time can be hidden. Timer also gets the progress bar, and Stopwatch can open its popup on a left click.
- **Screen time and Sunrise and sunset styles** (*their settings*): icon, text, 2-line, pill or ring, a choice of icons and colors, and a vertical layout. Screen time also gets a time format and a daily limit that turns it amber.
- **Day timeline styles** (*Day timeline settings*): strip, hourly columns, 24-hour dial or category share, in category colors or your accent, with length, thickness and range choices, and today's total beside it.
- **Merged AI limits** (*AI limits settings* or right-click): the 5-hour and weekly windows share one orb, ring, bar or column, 5h on the left and week on the right, in every style.
- **Hide AI limit labels and percentages** (*AI limits settings* or right-click): the 5h name, the Week name and the percentages each have their own switch for the dock.

### Changed

- **Pinned tray icons**: dropping one on the chevron now moves it to the left of the chevron instead of unpinning it, hovering a pinned icon says Shift+right-click opens its options, and the limit setting is now *Max icons left of chevron*.
- **Dragging on the dock**: the app icon, tray icon or widget you pick up now pops out of the dock, trails the pointer on a soft spring and comes to rest centered on it. Let go off the dock and it springs back to its place; nothing moves.
- **Simpler sunrise and sunset popup:** today's times, a countdown to the next one and where they are for. Latitude and longitude moved to the widget's settings.
- **Do not disturb switches in one click** instead of opening Windows Settings (still on its right-click menu), and it now shows whether it is really on. It has Windows' bell-with-z icon.
- **A smoother song gradient** (*Customize > Appearance > Glass > Colors from the playing song*): the dock and its popups now build the gradient the way SuiNotch does, the cover's two colors blending evenly across the whole surface instead of changing over in a narrow band with darkened ends. While a song plays, the dock's gradient also drifts gently to each side, unless the flowing gradient is on or animations are off.
- **Easier to read on glass** (*Customize > Appearance > Text color: Auto*): each widget now picks light or dark text and icons from what is really behind it, including the tint, the gradient and moving windows, instead of one choice for the whole dock. Faint icons are drawn stronger where they would disappear, and the text shadow turns light behind dark text. Existing glass docks are switched to *Auto* with the text shadow on once; you can pick *Light*, *Dark* or your own color again afterwards.
- **Icon color and text color are separate** (*widget settings > Style*): *Icon color* no longer recolors the text, and *Text color* no longer switches it off and now covers the smaller text too. Widgets with only an icon color set, including the *Accent pill* and *Neon* presets, get their normal text color back.
- **Calendar import** (*Customize > Clock*): *Remove events* takes away imported events only, and keeps your own. Imports now include the location, meeting link and reminder.
- **Timers from the Command Bar**: a new timer is added beside the running one instead of replacing it.
- **Tidier popups**: actions that were full-width or text buttons are now icon buttons in the header, named on hover: Wi-Fi and Bluetooth settings (beside airplane mode), *Open folder* (files), *Clear completed* (todos), *Clear* (clipboard). The calendar's *Today* sits between the month arrows. Other icon buttons (pin, remove, delete, refresh) are named on hover too.
- **Tidier AI limits panel**: *Style*, *Refresh*, hide from dock and disconnect are now grouped icon buttons, named on hover; *Used / Left* and the Antigravity dock choice are segmented controls; *Connect automatically* is a switch. The plan and the age of the numbers sit beside each name.
- **Fewer silent failures**: when an app, file or command cannot be opened, a note cannot be deleted, or a change cannot be saved, SuiDock now tells you. Refusing an admin prompt stays silent.
- **Wi-Fi without location access** (*Wi-Fi widget*): when Windows hides the networks from apps, the popup explains it and opens the right settings page instead of searching for ever. *Forget* asks for a second click, and a failed connection says what to check.
- **Missing folders** (*Stack, Downloads*): a folder that was moved, or whose drive is unplugged, is reported as missing with a *Choose folder* button instead of looking empty.
- **Commands form** (*Commands popup*): *Program* comes first and is ready to type in; *Add* says what is missing.
- **Searching** (*Clipboard, World clocks*): Enter picks the first match, and a search without results says so.
- **Calendar**: click *+N more* to see the rest of a day's events. An import reports its result in a message.

### Removed

- **Sparkline view style** (*Storage*): removed, as it looked the same as *Bar*. Widgets that used it show the bar.
- **Graph view style** (*CPU, RAM, Network, Storage, Temperature*): removed. Widgets that used it now show the value.

### Fixed

- **Update widget**: a waiting update now shows the download icon in the same color as your other icons, so it no longer fades into the dock; the red dot stays.
- **Custom docks showing early in Minimal mode**: their widgets appeared at once while the dock was still opening. They now fade in with the same timing as the built-in zones.
- **World clocks** could show an offset a minute short ("+0:59 h" for one hour).
- **Timers and Pomodoro ending late or silently**: they now end on time with no dock in view, after sleep and after a restart.
- **Cover art alone is centered** (*Now Playing*): with no words and no buttons shown, the widget now has the same gap on both sides.
- **Widget style reaches every widget** (*widget settings > Style*): the icon color now also colors CPU, RAM, network, storage, temperature, tray, world clock, sun times, screen time, Pomodoro, timer, recycle bin, update, show desktop and virtual desktops. The icon scale now also works on the battery, Pomodoro, timer, show desktop and virtual desktops, and clicks land on resized buttons (*Now Playing, Tray*).
- **Backdrop fine-tuning** (*widget settings > Style*): opacity, radius and border work on every backdrop they apply to, start at the value in use, and are hidden where they do nothing. Choosing the *Theme* colors by hand still counts as *Plain*.
- **Units in popups** (*Temperature, Network*): the popups now use Fahrenheit and Mbps when you choose them.
- **Docks missing on other monitors at start** (*fullscreen app*): if a fullscreen app was in front on the main monitor when SuiDock started, the other monitors got no dock until it was closed or minimized. They now appear right away, and only the covered monitor's dock stays hidden.
- **Dock menu on other monitors** (*right-click menu*): *Move to top/bottom*, *Minimal dock*, *Auto-hide* and *Floating pill* picked on another monitor's dock now change that monitor only, and show up in its per-monitor settings. Widget items in that menu act on that monitor's dock instead of the main one.
- **Floating dock behind apps**: the floating pill now stays over frameless app windows, and returns to the top if it drops behind an app. Fullscreen apps still hide it.
- **Dock disappearing after a graphics reset** (for example around a fullscreen app): after the GPU device was lost, the dock could not take its window back and then drew with a mix of old and new graphics objects, leaving it invisible or closing it. It now rebuilds cleanly.
- **Automatic restart**: with *Crash protection* on, SuiDock starts again by itself after a crash, or when it can no longer draw (at most 3 times in 10 minutes). Native crashes are now written to the log.
- **Settings lost to a damaged file**: one unreadable setting no longer resets all the others, and a damaged settings file is replaced by the copy from the last good start. The unreadable file is kept in the data folder, and one that another program has locked is never written over.
- **Importing the wrong file** (*Customize > Advanced*): a file without SuiDock settings is refused; it used to reset everything. An import no longer switches on *Save text history*.
- **Notes**: a note that cannot be read is no longer shown as empty and overwritten, and text that could not be saved stays in the editor and is tried again.
- **Clipboard history on disk** (*Save text history*): when it is off, saved text is now really deleted, including what earlier versions left behind. *Clear on exit* also holds after a crash.
- **Clipboard widget**: *Items to keep* works up to 100 (it stopped at 50), and copied images use less memory.
- **Todos on several monitors**: a change shows on every monitor's dock at once.
- **Log file**: it no longer grows without end.

## 0.1.5 (2026-12-11)

### Added

- **AI limits remaining quota & color options** (*AI limits popup & widget settings*): added a *Show remaining* toggle to display remaining quota (`100 - used`) instead of used percentage across the dock widget, popup meters, and tooltips, a *Sync with Now Playing* toggle (on by default) to tint bars, liquids, and dials with the playing song's cover colors, and a *Bar & liquid color* / *Color presets* row with custom color picker support (automatically disabled while synced with Now Playing).
- **Composable app icon hover animations & pop-out magnification** (*Customize > Effects > Hover*): combine any mix of *Magnify*, *Pop out*, *Wave*, *Lift*, *Tilt*, *Jelly*, *Bounce*, and *Float*, or pick a one-click combo preset (*Pop & Bounce*, *Pop & Tilt*, *Wave & Tilt*, *Jelly Pop*). When *Pop out* is active, magnified icons rise cleanly beyond the dock capsule without clipping.
- **Brightness scroll-wheel controls** (*Brightness widget settings*): added toggles to enable or disable scroll-wheel brightness adjustment, invert the scroll direction, and choose which monitors are adjusted per display.
- **Custom dock side placements**: added *After Left* and *Before Right* placement options to position custom docks beside the outer left or right zones, along with icon-labeled segmented buttons across Customize settings.
- **Per-monitor dock settings** (*Customize > Dock > Monitors*): an optional *Custom settings on this monitor* switch on each display lets you override its dock position, behavior (*Reserve / Auto-hide / Floating*), dock shape, capsule grouping, *Minimal dock*, *Overlay windows*, and dock size independently of your global Dock settings.
- **Custom docks improvements** (*Customize > Dock > Custom docks*): added a *Max width* slider when width is *Auto*, a *Widgets* summary on each custom dock card, *Duplicate* and *Move up / Move down* actions, and collapsed sub-options when a custom dock is turned off.

### Changed

- **Inline monitor names**: display listings in Customize and widget settings now show each monitor's hardware name inline alongside its resolution (e.g. `Display 2 · DELL U2723QE · 1920×1080`).
- **Customize scroll speed**: increased the base mouse-wheel scroll speed and rapid-scroll ramp in the Customize window and its dialogs.
- **Custom dock monitor toggles**: replaced the compact monitor chips with a dedicated *Show on* toggle switch for each display.

### Fixed

- **Clicking dock apps over fullscreen windows**: clicking an app icon on the dock now reliably brings that app to the front even when a fullscreen or borderless-fullscreen app is active, or right after Alt-Tab or opening the Start menu.
- **Pop-out panel & tooltip anchoring**: fixed pop-out panels, tooltips, and the Start menu spawning too high when *Pop out* headroom is active, and anchored panels directly over widgets inside custom docks and scrolled zones.
- **Custom dock overflow scrolling**: fixed horizontal scrolling not working on custom docks when *Scroll on overflow* is enabled and widgets extend past the capsule edge.
- **Customize mouse-wheel scrolling**: fixed scrolling not working after activating the Customize window via Alt-Tab, titlebar, or taskbar without clicking inside, or when hovering over it above a maximized background window.
- **Native taskbar staying hidden**: prevented Explorer's taskbar from re-appearing when unplugging and re-plugging monitors, or when opening the Start menu with the Windows key or the dock's Start button.

## 0.1.4 (2026-12-07)

### Added

- **Wi-Fi network list**: clicking the Wi-Fi widget now opens a list of nearby networks, like the Windows taskbar flyout. Connect to a saved or open network in one click, enter the password for a new one, and see signal strength and security for each. A wrong password leaves no half-saved network behind.
- Wi-Fi widget settings: choose what a left click does (*Network list*, *Switch on/off* or *Settings*), show the network name, show signal strength in the icon, switch Wi-Fi with a middle-click, and add an airplane-mode button to the list.
- **Window count badges**: a number on each app's icon shows how many windows it has open, in the accent color. In the Apps widget's settings, choose when it shows (*Off*, *2 or more*, *Always*), its style (*Solid*, *Soft*, *Outline*), shape, size, corner, color (accent or the app's own icon color) and limit (9+ or 99+).
- **Highlight pill switch** (*Customize > Effects > Highlight pill*): turn the hover highlight behind an icon on or off.
- Running apps' right-click menu: *Customize apps*, *Pin to Start*, *Open file location*, *Copy path*, *Properties*, and *Minimize*, *Maximize* and *Restore* for all of the app's windows.

### Changed

- Widget search ignores punctuation and spaces, so "wifi" finds "Wi-Fi".
- AI limits app icons and the Now playing buttons follow the widget's icon size.
- Widget settings have more room at the bottom.

### Fixed

- The system tray arrow no longer stays on the wrong icon after the tray popup closes without a click.
- Hover effects (wave, lift, tilt, magnify) now settle back to normal when the pointer leaves the dock, including across the dock's edge or when a drag starts.
- Apps with *minimize to tray* are found more reliably. SuiDock asks apps that were slow to start to show their tray icon again, reaches apps that listen on hidden windows, and retries an icon whose image could not be read.

## 0.1.3 (2026-12-04)

### Added

- **Now playing styles**: dress up the widget from its settings. Pick a one-click *Look* (Classic, Vinyl, Sleeve, Cassette, Neon, Minimal, Poster or *Surprise me*), or set each part yourself:
  - Show or hide the title, artist, subtitle, album, album artist, genre, track number, player and time, with text size, alignment, mono font, uppercase and long text that scrolls (resting each round or endlessly) or fades.
  - Colors for the title and details, including colors taken from the cover, a karaoke sweep and color drift.
  - Artwork as a rounded or round cover, spinning vinyl or CD, record sleeve, cassette, or hidden, with spin speed, tonearm, record color and glow.
  - Backgrounds (cover tint, blurred cover or gradient) and song progress as a line, ring, fill or waveform, with optional click to seek.
  - A visualizer (bars, dots or wave), with an optional *React to real sound* that is off by default.
  - Choose which buttons show (including a player switch), show them only on hover, restyle the play button, add track-change transitions and dim while paused. Nothing animates while paused, in fullscreen apps or with Windows animations off.
- Now playing: its settings preview shows a sample track to style with (*Placeholder preview*, at the top of the settings, on by default). Turn it off to preview what is playing; the sample still appears when there is nothing to show.
- AI limits: an eye button next to each connected subscription hides it from the dock, or shows it again, without disconnecting.
- AI limits: a *Connect automatically* switch (off by default) connects each Claude Code, Codex or Antigravity CLI found on the PC. Tools you disconnect by hand stay disconnected.
- **Glass on every popup panel and menu**: Right-click menus, widget popups and the Command Bar are now glass like the system tray popup, and menus pick light or dark text from what is behind them. The Customize window and tooltips stay solid.
- **Live glass and frost for panels** (*Customize > Appearance > Glass > Live glass*): *Live glass on panels* (on by default) shows what moves behind a panel, and *Panel blur / frost* (default 2.0) sets their frost apart from the dock's. Live glass needs the Liquid Glass style, the graphics card renderer and *Live capture* turned on, and a panel is hidden from screenshots while it is live.
- **Browse past days** in the Screen time and Day timeline panels with the arrows at the top, or Left and Right. Focus session marks show only for today.
- **AI limits widget**: See how much of your Claude, Codex and Antigravity subscription limits you've used, with reset times, on the dock. Add it from *Customize > Widgets*, click it and choose *Connect* for each one. SuiDock asks the command-line tool you're already signed in to and never reads your sign-in. Figures refresh every few minutes. Antigravity needs Antigravity CLI installed and signed in; the desktop app doesn't have to be running. Pick from nine styles with the popup's *Style* button or a right-click: Bars, Liquid, Blocks, Chomp, Rings, Orbs, Gauge, Orbit and Hourglass. Bars, Liquid, Blocks and Chomp can run horizontally or vertically. For Antigravity, pick which limits the dock shows: Gemini (the default), Claude & GPT, or both. Each provider is marked with its app's icon when that app is installed, or with letters if you turn *App icons* off.
- **SuiDock update widget**: When a new version is detected it appears on the right of the dock, with a dot on its icon. Click it to open Updates. Each version places it once, so removing it keeps it away until the next one, and it leaves after that version is installed. You can also add it yourself from *Customize > Widgets*.
- **Music pulse colors from the playing song**: A new *Colors from the playing song* switch lets every style take the cover art's colors while music plays, then go back to your color source.
- **Cover cycle** music pulse color source, which sways between the cover art's two colors.
- **Beat flash** music pulse slider: a white-hot flash on strong beats, used by the Beat and Shockwave presets.
- **Embers** (rising sparks) and **Fireflies** (drifting lights) music pulse presets.
- **Ember motion** for the music pulse: *Rise* (sparks lift, cool and fade) and *Drift* (lazy wander), besides *Twinkle*.
- **Command Bar pins**: A pin button on each row and a mark on pinned ones. Reorder pins by dragging, with Ctrl+Up and Ctrl+Down (add Shift for top or bottom), or from the actions menu. With nothing typed, Ctrl+1 to Ctrl+9 run the first nine pins.
- **Command Bar recent items**: What you opened lately follows the pins. Ctrl+Delete or the actions menu removes one, and *Clear history* removes them all.

### Changed

- Now playing: a title or details line too long for its space now scrolls endlessly instead of being cut off. *Long text*, in the widget's settings, brings back *Cut off*.
- **Screen time and Day timeline keep one month** of history. Older days are permanently deleted.
- **Colors from the playing song** is on by default. The music pulse switch starts on for everyone; the glass gradient keeps your saved choice if you already have settings.
- The system tray popup's own *Popup frosting* now starts at 2.0 instead of 3.5. A value already saved in your settings is kept.
- Embers now fade out and reappear at new spots across the whole rim and capsule. *Twinkle speed* is now *Motion speed*, and *Pattern seed* and *Shuffle* are gone.
- Command Bar: pinned items rank higher while you type, and a pinned file or bookmark is found by name without its prefix.

### Fixed

- Apps with a tray icon (Discord, Steam and the like) no longer vanish from the dock when minimized. Only apps hidden in the tray are left out.
- An app no longer blinks out of the dock for a moment when it is minimized or restored.
- Running apps keep their icon when the dock is full: unused pins make way first, then icons narrow. The window in front is never treated as hidden in the tray.
- The Apps widget no longer asks for more room than it has while icons magnify under the pointer, which could hide it.
- Command Bar: pinned apps and settings keep their extra actions (such as *Run as administrator*) on the home page.
- Command Bar: pinning when all 30 places are taken now says so.
- Customize: selected buttons (such as a widget's *Left / Center / Right*) and sliders no longer stay on the old value while a fullscreen app is open on any screen.

## 0.1.2 (2026-12-01)

### Added
- **Custom docks per monitor** (*Customize > Dock > Custom docks*): Switch each custom dock on or off for every monitor, in place of the *Main only / All monitors* choice. A monitor whose own docks are hidden can still show a custom dock.
- **Resize the continuous bar**: With *Capsule grouping* set to **Bar**, drag either end of the bar to set its width in every dock behavior, not only Floating. It stays centered and the side widgets follow its ends. Double-click an end to restore the automatic width; outside Floating, dragging back out to the whole edge does too. *Customize > Dock > Bar width* sets it too.
- **Featured settings** (*Customize > General*): The easy-to-miss extras in one place: live glass, animated and song-colored gradients, music pulse, minimal dock, custom Start icon, app badges, desktop peek and focus mode. A shortcut there opens the Glass settings.
- **Gradient colors from the playing song** (*Customize > Appearance > Glass*, off by default): While music plays, the dock and its glass popups take their gradient colors from the cover art, fading between songs and back to your own colors.
- **Custom Start icon** (the settings button on the *Start* widget's card): Pick one of 12 preset icons or your own image. GIF and animated WebP files play on the dock, with a switch to keep them still.
- **Drag pinned tray apps**: Drag a pinned icon on the dock to reorder it, move it between the tray bar and outside the tray, or drop it on the tray arrow to unpin it.
- **Pinned tray app menu**: Shift+right-click a pinned icon to unpin it, move it left or right, move it into or out of the tray bar, open the app menu or tray settings, or customize the dock.
- **More in widget settings**: Monitors have an *Icon* view and a 10 second refresh; Network picks download, upload or both; Storage picks the drive; Clipboard history has *Save text history* and *Clear history*; Clock imports and removes calendar files; Folder stack and Downloads open their folder; Recycle Bin opens or empties it; World clocks, Sunrise and sunset, Wi-Fi, Audio output, Virtual desktops and Command Bar have shortcuts to their popups and settings.
- **Per-widget Style tab** (every widget's settings window): Customize width (Auto, Roomy, Wide, Custom), inner padding, outer spacing, backdrop style (None, Pill, Tile, Outline, Underline, Glass), icon scale, icon/text colors, dividers, style presets, and bulk actions (*Copy to group*, *Apply to all*, *Reset style*) with live preview.
- **New widget views & wide layouts**: Ring and 2-line views plus Graph-behind-value and per-core CPU bars for Monitors; Ring level indicator for Volume; progress bar and capsule fill for Pomodoro; stretched active-desktop capsule for Virtual Desktops; Stacked and Wide clock styles plus ISO date format; app-icon-tinted running indicators for Apps; Wide layout with progress bar and cover-art tint backdrop for Now Playing; next-task preview for Todos.
- **Live Microphone ring, pinned Commands, and multiple Folder stacks**: Live input level ring and muted pill for Microphone; pin favorite commands as direct dock buttons; add extra folders to Folder stack.
- **Move whole widget with Shift+drag**: Shift+click-dragging on the *Apps* widget or pinned *System tray* icons moves the entire widget instead of reordering individual icons.
- **Widget settings preview and bottom row**: Each widget's settings window previews it as you change it (Apps changes show on the dock). The bottom row moves the widget between Left, Center and Right, adds or removes it, or resets its settings. Reset keeps cities, location, folders and saved clipboard history.

### Changed
- **Tidier Customize window**: Related switches are now groups of chips (Command Bar sources, effects, monitor and widget options), with a tick on each one that is on and a description when you point at it. Paired actions share a row.
- **Shorter Glass and text pages**: The four gradient colors share one editor, color presets are one row, and rarely used sliders are behind **Show fine-tuning**. Text color is one choice (Auto, Light, Dark or Accent), and Dock size includes Custom. Settings under a switch that is off are hidden until you turn it on; search still lists them.
- **Settings that moved**: Shape, size and capsules are under *Customize > Dock*. Glass is under *Appearance*, Music pulse under *Effects*, widget settings under *Widgets* and Updates under *About*, each picked with the buttons under the page title. Focus mode, desktop peek and app badges are with their widgets, and on *General > Featured*.
- The **Floating** dock shape is now called **Inset**, so it differs from the Floating behavior. The second **React to** setting of the music pulse is now **Frequencies**, and Customize uses one spelling for color and center.
- The dock gets out of the way of borderless and windowed fullscreen apps: it hides for one that fills the screen, and sits behind an active borderless window that lies over it.
- Popups use the animated gradient when it is on: the tray popup and window previews animate it, and menus and other popups show it over their solid background.
- App window previews open over the hovered app's icon, not the middle of the Apps widget.
- Pinned tray apps stay on the dock when the System tray widget is not on it, and during focus mode.
- **Simpler widget settings**: Related switches are chips and related actions share a row. Pomodoro, Timer, the Now playing width, monitor warnings and the file popup item count offer common values, with sliders under *Custom*. The tray's popup columns, icon sizes and popup glass are behind **Show fine-tuning**.
- *Customize > Widgets > Widget settings* shows one widget at a time, picked from a list; search still covers all. Widget right-click menus are shorter, and the rest of their options are in the widget's settings.

### Fixed
- With *Capsule grouping* set to **Bar**, custom docks get their own room: the bar shrinks to fit beside them instead of running under them, in every dock behavior.
- Release notes on the Updates page no longer show asterisks around italic text.
- Dragging a separated, side or custom dock's edge now stops before it would overlap a neighboring dock or leave the screen.
- In Floating mode, the left and right docks now move out to make room for inline custom docks instead of overlapping them.
- In *Customize > Widgets*, the card of a widget on an inline custom dock no longer draws **+ Add** over its settings button; it shows the remove button and zone picker.
- Right-click menus open at the pointer, including in the Command Bar and in scrolled dock sections. They flip or shrink to stay on the monitor you clicked.
- Clicking an app or a window preview now reliably brings that window above the others and focuses it, including the dialog it is waiting on.
- Monitor **View style** in widget settings now works after picking *Icon only* or *Show sparkline* from the right-click menu.
- Folder stack settings no longer repeat its right-click menu as a list of switches.
- **Wheel step** for Volume and Brightness shows the 4% default as picked.
- Removed settings that did nothing: the Network warning threshold and the Storage refresh interval.
- **Show date** set to *Off* now hides the date on the Digital clock. A clock that never had it switched off keeps its date.
- **Dynamic highlight pill & rounded clipping**: The hover/active highlight pill updates immediately when a widget's visible content changes (such as toggling *Brightness* or *Volume* percentage text, or when *Brightness* has no monitor connected) and stays within the dock capsule with all four corners rounded.

## 0.1.1 (2026-11-30)

### Added
- **Animated 4-color glass gradients & presets** (*Customize → Appearance → Tint & gradient*): Curated presets (Oil Slick, Cosmic, Bubble Gum, Aurora, Ember, Dark Mode, Ocean, Sunset, Berry), up to 4 custom tint stops, gradient angle, X/Y scale, animated wave toggle, and speed control.
- **Animated style previews & update modal** (*Customize → Appearance* & *Updates*): Live animated style preview cards, an in-app update details modal, and **Notify me** as the default update mode.
- **Separate capsule layout & horizontal scrolling** (*Customize → Dock*): Custom min/max widths for Center and Side capsules, horizontal mouse-wheel/tilt scrolling, seamless infinite loop, snap-to-icon, reserved edge scroll arrow gutters, 2 px scroll bar pill, hover edge auto-pan, carousel edge taper, wheel priority, capsule gap/inner padding, center lock, and dim inactive capsules.
- **Inline custom docks & manual drag-resizing** (*Customize → Dock*): Create extra inline custom docks beside the main center dock (centered together by average, with Left/Right-of-center placement, Main-only/All-monitors toggle, width, and overflow scroll), and drag the left/right edges of separated capsules, floating bars, or inline custom docks directly on screen to resize (double-click an edge to reset to `Auto`).
- **Per-monitor dock & side-dock controls** (*Customize → Dock → Monitors*): Per-display toggles for each detected secondary monitor to show or hide its dock and individually toggle its Left, Center, and Right zones/capsules, plus a **Pinned apps on main monitor only** option.
- **Apps sorting** (*Customize → Options → Apps*): Sort apps by Default, Name, Color, Running first, or Recent, with an option to keep pinned apps first.
- **System tray custom styling** (*Customize → Options → System tray*): Override bar/popup icon sizes, bar pill backdrop, popup icon background tiles, popup glass, frosting, tint opacity, and corner radius.
- **Volume level bar options** (*Customize → Options → Volume* & right-click menu): Balanced spacing around the icon and level bar, a **Show level bar** toggle to hide the bar, and a **Horizontal / Vertical** orientation selector.
- **Brightness & slider polish**: Quick-reset button on Brightness sliders (remembers pre-edit value) and smoother rubber-band slider feel.

### Changed
- **Performance & automatic gaming pause**: Automatically pauses animated gradients, live glass capture, music pulse, and Customize style previews across all monitors while a fullscreen game or app is running (keeping docks on other monitors visible and responsive); paces ambient animations more gently (and further on battery) while keeping hover, drag, scroll, and resize at full responsiveness; optimizes the glass shader and caches system settings and drawing resources.
- **Fast startup**: *Start with Windows* now registers a per-user Task Scheduler logon task with Above Normal priority and zero delay (cleaning up legacy Startup Run entries), boosts startup CPU priority during initialization, and defers the watchdog thread until the dock is up.
- **Customize window on dock**: The standalone Customize window now appears as an app button on the dock while open.
- **Widget options sorting & tray icon sizing**: Sorted *Customize → Options* widget sections and the "On This Page" sidebar outline alphabetically, and raised upper tray icon size limits so pinned tray icons scale cleanly on Large docks.

### Fixed
- **Live wallpaper backdrop fallback**: Falls back to capturing the desktop wallpaper host when Wallpaper Engine or placeholder wallpapers are active.
- **Smoother resizing & settings tweaks**: Eliminated tooltip stutter during dock edge resizing and stopped unnecessary wallpaper reloads when adjusting settings.
- With Overlay windows on, Live capture set to Auto now runs, so the dock's glass can refract the windows behind it.
- App icon hover/active highlight pills now scale proportionally across all dock sizes, align accurately inside scrolled/looped capsules, and reflect live minimized window state.
- Non-looping horizontal-scrolling *Apps* capsules now align their visible inner width to whole icon cells and snap cleanly to the end so the last icon is not cut in half at rest or scroll stops.
- **Carousel edge taper** now scales individual app icons near clipped capsule edges in addition to single-icon widgets.
- Customize modal dialogs now clip and scroll cleanly with the mouse wheel, and the *Separate capsules* section uses a supported icon.

## 0.1.0 (2026-11-28)

### Added
- SuiDock has its own icon, Sui the water drop resting on a dock. It shows on the app and installer, in the Customize window's taskbar button, and inside Customize.
- Fixed: one side of a dock capsule could look softer or fainter than the other, most visible on the Docked shape. Capsule edges now land on whole pixels.
- Music pulse: light that runs along each capsule's exact outline, round a docked capsule's curved shoulders, and follows the sound, scaled to how loud things have been lately so quiet audio shows too. Switch it on in *Customize → Effects* and shape it in the new *Pulse* tab, which has a live preview and a demo beat. Presets (Classic, Album, Aura, Neon, Minimal, Beat, Stereo) plus up to 12 of your own, which you can rename and copy or paste as text. Colours from your accent, the Windows accent, the cover of what is playing (two vivid colours, or the same method as SuiNotch), the active app, your own pair or a slow drift, as one colour, a gradient or two tones. Climb, Breathe, Comet and Underglow styles, adjustable blur, edge blending that melts the rim, line and glow into each other (on by default; at 0% they are crisp stripes), widths, wash, sensitivity, fall and direction, stereo sides, and choices for which monitors and capsules light, which audio output it follows, and what happens on battery or during focus sessions. By default it reads only how loud the output is. Reacting to bass, treble or a spectrum is optional and off: those choices capture all audio being played on that output, calls included, to measure it. The sound is held in memory briefly and never saved or sent. Capture runs only while the pulse or its preview is in use, stops when the screen is locked or a fullscreen app covers it, and cannot be turned on by a preset or an imported settings file.
- A new Effects tab in Customize. App icons can magnify, lift, wave, wobble like jelly or tilt under the pointer. A highlight glides between icons, icons give way when pressed, apps hop as they start, shake when they ask for attention, and grow in or shrink away, badges and running indicators animate, and widgets rise into place at startup. Optional, off until you switch them on: a spotlight under the pointer, a dip where you click the glass, capsules that flow and melt when the layout changes, more colour fringing on hover, a tint taken from the active app, and a music pulse. With Windows animation effects off the animations stop; magnify, the spotlight and the extra colour fringing still work, and the highlight and tint change at once. Effects that have finished draw no further frames.
- A dock that replaces the Windows taskbar, with glass capsules that refract your wallpaper. The taskbar comes back when SuiDock quits, crashes, or when you press Ctrl+Shift+Alt+F12. Maximized windows stop at the dock on every monitor, at every dock size.
- In Customize, the highlight of option selectors glides to your choice, and its colours fade along with it. It moves at once when Windows animation effects are off.
- Double-click the value beside a slider, in Customize or the Brightness popup, to type an exact number. Values outside the slider\'s range are held to its minimum or maximum. Enter saves, Esc cancels.
- Text boxes, including the Command Bar, now select text: Ctrl+A, Shift with the arrows, Home and End (add Ctrl to jump by words), Ctrl+X, Ctrl+C and Ctrl+V on the selection, Ctrl+Delete for the next word, and Ctrl+Z and Ctrl+Y to undo and redo. In the Command Bar you can also select with the mouse: click to place the cursor, drag to select, or double-click a word. Typing with AltGr no longer triggers Ctrl shortcuts.
- Fixed: typing in the Command Bar could close SuiDock without a word. So could Ctrl+Backspace or Ctrl+Left in a text box after a non-breaking or full-width space.
- If something in SuiDock fails, only the part that failed stops: a Command Bar source leaves out its results, or the popup or window closes. The dock stays open. If failures keep coming, SuiDock closes and brings the Windows taskbar back. The log records where each failure happened, without what you typed or copied.
- Docks on every monitor. Other monitors show their own apps.
- Clicks and scrolling in the empty space between capsules reach the window underneath, while right-click there still opens the dock menu (not in auto-hide mode).
- Menus and popups close on any click outside them.
- Dock shapes: Floating (detached capsules), Docked (curved shoulders blending into the screen edge) and Flat (square against the edge).
- Minimal dock: each part of the dock tucks into a thin line in its own place on the screen edge, and pointing at a line brings out only that part (continuous bar styles have a single part). The lines follow your dock shape and style. Maximized windows use the full screen. Switch it on in Customize or the dock's right-click menu.
- The dock's shadow fades out softly instead of being cut off at the dock's edges.
- While SuiDock runs, the hidden Windows taskbar no longer keeps space reserved in any dock mode, so apps get the whole screen apart from the dock's own space. The space comes back when SuiDock quits.
- The app right-click menu now has Customize dock.
- Every monitor's dock updates as soon as you close a window or move it to another monitor, including with Win+Shift+Arrow.
- A General tab in Customize: Start with Windows, crash protection for the taskbar, settings export and import, restart, and quit and restore taskbar (quitting moved here from the right-click menu).
- Shift+right-click anywhere on a dock, including on widgets and apps, opens the dock menu.
- The Windows Start menu and Search open beside the dock's Start button, on the dock's monitor, whether you click it or press the Windows key. Switch this off in Customize, General.
- When the Windows taskbar is on a different edge from the dock, Customize, Dock offers a button to Windows taskbar settings. Matching them makes Start animate from the dock.
- The dock lists windows as the Windows taskbar does: Start, Search, notification and text input panels, and overlays that cannot be activated stay off it.
- Drag a widget from Customize, Widgets onto any dock to add it or move it. While you drag a widget, there or along the dock, the dock makes room and shows an outline where it will land, and the widgets glide into place. Esc cancels a drag from Customize. Drag to scroll no longer works on widget cards; use the wheel or the scrollbar.- The Customize window stays on its monitor when it redraws, even with the pointer on another one.
- Far fewer apps go missing from the system tray: SuiDock now stays in a position to receive their icons, asks again when an icon does not come back, and shows apps that only send an update and icons larger than 256 pixels.
- Tray icons SuiDock has received come back after SuiDock restarts, for apps that are still running, even if they do not register again.
- Tooltips stay on the dock's own monitor, moving inward near its edges and shortening long text on narrow screens.
- Apps: pinned and running apps with their icons (apps tucked away in the tray stay out of the list), live window previews on hover, recent files in the right-click menu, dropping files on an app to open them, switching apps by hovering while dragging, and magnify on hover.
- System tray icons, shown in a grid with optional pinning to the dock.
- Command Bar (Win+Alt+Space): one search box for apps, Settings and Control Panel pages, files (Windows Search), open windows, clipboard history, bookmarks, Windows Terminal profiles, Remote Desktop hosts, services, the registry, live performance, folders, links and commands.
  - It also calculates (`=`), answers time and date questions (`)`), runs system commands such as lock, sleep and restart, changes dock settings and quick controls (volume, brightness, Wi-Fi, dark mode), adds todos and notes, and starts timers.
  - Prefixes search one kind of thing: `>` commands, `<` windows, `:` registry, `$` settings, `??` web, `file `, `clip `, `bm `, `svc `, `rdp `, `script `.
  - Ctrl+K lists more actions for a row (run as administrator, show in File Explorer, copy path and more). Ctrl+P pins a row to the list shown before you type. Ctrl+D shows details. Shut down, end process and similar actions ask first.
  - It learns what you open often and lately, and remembers commands you ran.
  - Your own commands as `.json` files in `%APPDATA%\SuiDock\commands`, with an `{arg}` for text you type after the name.
  - A Command Bar tab in Customize: shortcut, where it opens, Esc, double-click, details, web search engine, what it searches, clear history, and import of pinned apps, history and preferences from the PowerToys Command Palette.
  - Optional: Win+Ctrl+Alt+1 to 9 run your first nine pinned items, and the Start button can open the Command Bar.
- Keyboard control of the dock (Win+Alt+D).
- Widgets:
  - Start, Show desktop and Notifications.
  - Battery, volume, audio output and microphone.
  - Now playing.
  - Clock with a month calendar and calendar file import, world clocks, and sunrise and sunset.
  - Pomodoro, timer and stopwatch.
  - Screen time and a day timeline.
  - CPU, memory, network, storage and temperature.
  - Wi-Fi, Bluetooth, airplane mode, mobile hotspot, brightness, dark mode, Do Not Disturb, keyboard language and the touch keyboard.
  - Todos, notes and commands.
  - Downloads, Screenshots, Recent files, folder stacks and the Recycle Bin.
- Styles (Liquid Glass, iOS Glass, Midnight, Black, White), three sizes, top or bottom edge, reserve space or auto-hide, light/dark/system theme and accent color.
- A Customize window with Widgets, Appearance, Dock, Widget options and About tabs: add, remove and place widgets, pick a style from previews, and change theme, size, position, monitors and clock or battery looks. Changes apply at once, and the window follows your theme and scales with the dock size. It opens at 1280 × 800, or smaller to fit your screen.
- A new right-click menu on the dock in the SuiDock style that follows your theme, with quick actions (add widgets, customize, move the dock, auto-hide, Task Manager) and arrow-key navigation. The menus for apps, tray icons, files and the Start button use the same style.
- Settings export and import.
- A choice of renderer: low memory (CPU) by default, or graphics card.
- Live glass: one switch makes the glass refract open windows in real time, in the dock and the system tray popup, including on rotated screens (graphics card renderer; the dock is hidden from screenshots while it is on).
