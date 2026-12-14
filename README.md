# bubbleTranslate

Select text anywhere — a PDF, a terminal, a browser, an editor — with a key
held (Alt by default, Option on a Mac) and a small bubble appears at the cursor with the
translation. Runs on macOS, Windows and Linux.

The translator, the provider chain and the interface are the same code on all
three. What differs is how a desktop lets an application find out what is
selected, which is a surprisingly large difference: see
[How it reads the selection](#how-it-reads-the-selection).

## Install

| | Download | What you get |
|---|---|---|
| **macOS** | [`bubbleTranslate.dmg`](https://github.com/pelamx/downloads/releases/latest/download/bubbleTranslate.dmg) (14 MB, Intel + Apple Silicon) | An app bundle to drag into Applications |
| **Windows** | [`bubbleTranslate-windows-x64.zip`](https://github.com/pelamx/downloads/releases/latest/download/bubbleTranslate-windows-x64.zip) (7 MB, Windows 10 and 11) — or the [bare `.exe`](https://github.com/pelamx/downloads/releases/latest/download/bubbleTranslate.exe) (17 MB) | One executable to double-click |
| **Linux** | [`bubbleTranslate-linux-x86_64`](https://github.com/pelamx/downloads/releases/latest/download/bubbleTranslate-linux-x86_64) (16 MB, any distribution with glibc 2.28 or newer) | One executable to `chmod +x` and run once; it installs itself |

The download is the metered build: three free translations a day, three
screen boxes and three whole screens, and Pro to lift the limit — see [The free allowance and Pro](#the-free-allowance-and-pro).
It needs no Rust toolchain; building from source is covered below.

### macOS — from the DMG

Open the DMG and drag **bubbleTranslate.app** onto the Applications folder.

The app is signed with a Developer ID and notarized by Apple, so it opens like
any other download — no "could not verify" warning, nothing to clear in
System Settings. That holds from 0.4.9; a DMG of 0.4.8 or older still needs
**System Settings › Privacy & Security › Open Anyway** once on its first
launch.

Then grant Accessibility — the one permission the app needs, and the subject of
[the next section](#granting-accessibility-macos). Without it macOS will not
tell the app what is selected, and no bubble ever appears.

### macOS — from source

```sh
./bundle.sh
open bubbleTranslate.app
```

`bundle.sh` builds and assembles `bubbleTranslate.app` in place. Run
`./setup-signing.sh` first if you expect to rebuild often; it is what keeps the
Accessibility grant from going stale, explained below.

### Windows — from the .exe

**Take the zip.** A browser asked to download a bare unsigned `.exe` says
*"bubbleTranslate.exe isn't commonly downloaded. Make sure you trust it before
you open it"* and throws the file away unless the warning is clicked through —
which is why the table above offers `bubbleTranslate-windows-x64.zip` first.
It holds the same executable, downloads without the warning, and is 7 MB
rather than 17. Right-click it and choose **Extract All**.

To take the `.exe` directly anyway, click through the warning rather than
around it: in Edge, open the downloads flyout, click the `···` beside the
file, choose **Keep**, then **Keep anyway**; in Chrome, click the `⌄` on the
download and choose **Keep**. Either way the bytes are the ones listed in
`SHA256SUMS.txt` on the release, which you can check before running anything:

```powershell
Get-FileHash .\bubbleTranslate.exe -Algorithm SHA256
```

Then put `bubbleTranslate.exe` wherever you keep programs and double-click it.
There is nothing to install: the C runtime is linked in, so no Visual C++
redistributable is needed, and the settings are written to
`%APPDATA%\bubbleTranslate` the first time it runs.

The file is not code-signed, so SmartScreen stops the first launch with
*"Windows protected your PC"*. Click **More info** and then **Run anyway**.
That is once per machine, not once per launch, and it is a statement about a
certificate we have not bought rather than about the file.

Both warnings are the same missing certificate, not a virus scanner: nothing
is detected in the binary. Without a signature, Windows rates a download by
how many machines have seen that exact file, and every release is a new file
that starts at zero.

No permission is needed after that — Windows lets any application read another
one's selection within your own session — so it starts watching immediately.
Two things are worth knowing:

- **The tray icon starts hidden.** Windows 11 puts every new notification icon
  behind the `^` chevron next to the clock. Drag the globe out of that flyout
  onto the taskbar to keep it in view; it is how you reopen the window and how
  you quit.
- **A window running as administrator is invisible to it.** Windows blocks a
  normal program from reading an elevated one, so a selection in, say, an
  elevated PowerShell produces no bubble. Nothing can be granted to change
  that short of running bubbleTranslate elevated too, which is not worth it.

The diagnostics print to the terminal that started them:

```powershell
.\bubbleTranslate.exe --check      # are the backends answering?
.\bubbleTranslate.exe --license    # what is this install entitled to?
```

Because the app is built for the windows subsystem — so that launching it from
an icon never flashes a console — PowerShell does not wait for it, and the
output arrives just after the prompt returns. `Start-Process -Wait -NoNewWindow
.\bubbleTranslate.exe --check` keeps the two in order if that matters.

### Linux — from the binary

One statically-named, dynamically-linked x86-64 executable. Nothing is signed
or quarantined on Linux, so there is no Gatekeeper equivalent to get past and
no permission to grant — the desktop publishes the selection itself. It just
needs the executable bit:

```sh
chmod +x bubbleTranslate-linux-x86_64
./bubbleTranslate-linux-x86_64 --check     # confirms the backends answer
./bubbleTranslate-linux-x86_64
```

`--check` runs one translation through each provider and prints the result
without opening a window, which separates "the app is broken" from "the network
is" on a first run.

**The first run installs it.** Started from anywhere else, it copies itself to
`~/.local/bin/bubbleTranslate`, adds a launcher and an icon to the application
menu, and carries on from the installed copy, which is also what "start at
login" points at. Running a newer download later replaces the installed copy
and takes over from the one that is running; an older download leaves a newer
install alone. A copy under `/usr`, `/opt` or `/nix` belongs to a package
manager and is left where it is.

**It runs on any distribution from the last several years** — anything with
glibc 2.28 or newer: Debian 10, Ubuntu 20.04, Fedora, RHEL and Rocky 8, Arch,
openSUSE and everything newer. The release is built against that old glibc on
purpose, so the one download serves them all.

Everything else it needs is already on any desktop that can run a GUI, and is
loaded at runtime rather than linked: `libGL`, `libxkbcommon`, and
`libwayland-client` on a Wayland session.

To install it properly — on your `PATH`, in the application menu, with an icon
— take the launcher and icon from this repo alongside it:

```sh
install -Dm755 bubbleTranslate-linux-x86_64 ~/.local/bin/bubbleTranslate
install -Dm644 linux/bubbleTranslate.desktop ~/.local/share/applications/bubbleTranslate.desktop
install -Dm644 linux/bubbleTranslate.svg ~/.local/share/icons/hicolor/scalable/apps/bubbleTranslate.svg
```

No root, nothing outside the XDG user directories. Uninstalling is deleting
those three files. To update later, download the executable again and repeat
the first line.

### Linux — from source

The recommended route on any distribution that the prebuilt binary refuses, and
the one that keeps working as your system moves:

```sh
./linux/install.sh
```

Builds with `cargo`, then installs exactly the three files above into
`~/.local`. Run it with `bubbleTranslate`, or find it in the application menu.
It also checks your session first and says which selection backend you will
get, which is worth reading — see [How it reads the
selection](#how-it-reads-the-selection).

### What Linux needs

- **XWayland**, on a Wayland session. The interface is drawn as an X11 client
  on every desktop, because a Wayland window is not allowed to choose its own
  position and the bubble has to appear at the cursor. Reading the selection
  does *not* go through X11 — see below.
- **A tray**, if you want to close the window without stopping the translator.
  Any StatusNotifierItem host will do, which is what waybar, quickshell, KDE
  and XFCE all expose a tray through; GNOME needs the AppIndicator extension.
  Without one the app still works, but the main window *is* the app and closing
  it quits — see [Running with no window](#running-with-no-window).
- A font with coverage past Latin, if you translate into Chinese, Japanese,
  Korean, Arabic or Cyrillic. Any Noto CJK package will do; `fc-match` is asked
  where it went.
- **Tesseract**, to read text off the screen with Ctrl+Shift+E, and a language
  pack for each language you read from: `pacman -S tesseract tesseract-data-eng`
  on Arch, `apt install tesseract-ocr tesseract-ocr-eng` on Debian and Ubuntu.
  Every installed language is tried at once, so install the ones you read and
  no others. Nothing else in the app needs it.

### Granting Accessibility (macOS)

Either route, the first launch asks for **Accessibility** permission. Grant it
in System Settings › Privacy & Security › Accessibility, then **quit and
relaunch** — the event tap is installed at startup, so it needs a restart to
take effect.

macOS ties this permission to the app's exact signature. An ad-hoc signature —
what `codesign --sign -` produces — has no stable identity, so its designated
requirement is the binary's own hash:

```
designated => cdhash H"e39883dc..."
```

Every rebuild changes that hash, macOS sees an unrelated program, and the grant
stops applying **while the switch still reads "on"** — a confusing failure,
because nothing looks wrong.

Run `./setup-signing.sh` once to stop this. It creates a self-signed
certificate and `bundle.sh` signs with it from then on, which pins the
requirement to the identity instead:

```
designated => identifier "com.pelamx.bubbleTranslate"
              and certificate root = H"c0a427ea..."
```

Later builds keep satisfying that, so the grant survives rebuilds. Grant
Accessibility once after the switch and you are done. Without the certificate
the app still builds and runs — it just costs a re-grant every time.

The certificate is self-signed, so **Gatekeeper is unaffected**: a downloaded
DMG still shows the "could not verify" warning. Removing that needs a paid
Developer ID, covered under [Building an installer](#building-an-installer).
The private key lives in `~/.config/bubbletranslate` (mode 600, outside the
repo). Back it up — losing it means a new certificate, and one more re-grant.

If a grant has already gone stale, clearing the entry is quicker than hunting
the toggle:

```sh
tccutil reset Accessibility com.pelamx.bubbleTranslate
```

The app shows a Dock icon only while the main window is open. That is not
cosmetic: macOS will not bring a background-only app to the front, so the app
becomes a regular one for as long as it has a window, and drops back to
background when you close it — which is what keeps the bubble from stealing
focus from whatever you are reading.

## Running with no window

A translator spends nearly all its time waiting, so the window is somewhere to
visit rather than somewhere to live. Both platforms put a globe in the desktop's
own strip of indicators — the **menu bar** (🌐) on macOS, the **tray** on Linux
— and that icon is what the app is when its window is closed.

- **Closing the window does not quit.** It puts the interface away; the
  translator carries on watching selections. Close it however your desktop
  closes windows — the red button, `Super+W`, whatever you use.
- **Clicking the icon brings the window back.** On macOS, launching the app
  again does the same.
- **Quit lives in the icon's menu**, and nowhere else. That is deliberate: a
  window you can dismiss by reflex should not also be the thing that stops the
  app.

To skip the window entirely at startup, tick **Start without the window** in
the main window's Behaviour section, or pass the flag:

```sh
bubbleTranslate --background
```

The setting is for making it the habit; the flag is for an autostart entry that
should not depend on the config agreeing. Add `--background` to `Exec=` in
`bubbleTranslate.desktop` and the app comes up as nothing but its tray icon.

There is one safeguard. On Linux the tray is a negotiation with the desktop and
it can fail — a session with no StatusNotifierItem host has nowhere to put the
icon. Where that happens the app says so on stderr and falls back to the older
arrangement: the main window *is* the app, and closing it quits. An app you have
started invisibly and cannot reach is worse than an unwanted window, so
`--background` opens one rather than leaving you with neither.

## The main window

- **Translate** — a scratch box for text you paste in, using the same chain
- **Languages** — target and source language
- **Providers** — reorder the chain with ↑↓, set the DeepL key and MyMemory
  email, and **Test providers** to see which backends answer right now
- **Account** — the plan, what is left of today's allowance, and the box to
  paste a licence key into
- **Behaviour** — bubble text size, auto-hide delay, settle delay, length cap
- **Recent** — what the bubble has translated this session, with copy buttons

Every change saves immediately to the config file.

## The free allowance and Pro

Three translations of selected text a day, free, and apart from them three
boxes read off the screen (Ctrl+Shift+E) and three whole screens
(Ctrl+Shift+F). Each count comes back at your local midnight. After the last
one, the bubble still appears where the translation would have and
says today's allowance is spent, with the button that lifts it. It does not
fail silently, it does not stop responding to the gesture, and it does not hide
the one control that solves the problem it is describing.

**Pro** removes the limit: unlimited translations on up to three machines,
$2.67/month or $21.89/year. Billing goes through Paddle, which is the merchant of
record, so it is charged in your own currency with local tax included.

What counts against the day is deliberately narrow, because three is a small
number and the bubble fires on every finished selection:

| Counted | Not counted |
|---|---|
| A translation you asked for that came back | Anything that failed, or that no provider could translate |
| The first reading of a piece of text | Re-selecting text already translated |
| | Switching the target language on text already on screen |
| | A selection too short or too long to translate at all |

**An install that predates the allowance keeps unlimited use** — the limit applies
to installs that meet it for the first time, and taking something away from
people who already have it is the one thing this cannot undo.

There are no accounts and no passwords. A purchase produces a licence key,
which is exchanged once for a signed token that is then checked locally
against a key compiled into the binary. Pro only lifts a counter, so the text you select goes to the providers
exactly as it does on the free tier. The licence service is on the path of a
translation in one case only: when Google and MyMemory have both failed and
you have no DeepL key of your own, it passes the text to DeepL with its key
and keeps nothing but a count, rationed to 50 a day per install.
The token is good offline for up to 30 days between checks, and never outlives
the subscription period it was issued against by more than a few days.

The count itself is a day number and a total. What you have translated is never
written to disk, not even hashed — an app that reads whatever you highlight has no
business leaving a record of it behind.

Once a day while it runs, the app tells the licence service it is in use: a
hashed install id, the OS, the version, free or Pro, and how each translation
backend fared that day. That is the whole message — never the text, never the
languages, never the licence key. It is how we count the installs that are
alive — actually in use — on free and on Pro, which downloads cannot show.
Between those, while the app is open, it sends the same install id and nothing
else every five minutes, which is how we know how many copies are open right
now. Both are used only as totals, never to identify anyone. Set
`usage_ping = false` in the config to turn both off.

The backend counts are there because the provider the chain leads with is an
undocumented endpoint that can begin refusing at any time; without them a day
when it breaks for everyone looks exactly like a quiet day. They are added into
a daily total across all installs rather than stored per install, and the same
numbers for this machine alone are readable locally:

```sh
./bubbleTranslate --health
```

which prints, for today, how many translations each backend produced and how
many times it could not answer. It is the record `--check` cannot give: that
one asks the backends how they are right now, and passes the moment a broken
endpoint recovers.

To see where an install stands without opening a window:

```sh
./bubbleTranslate --license
```

which prints the plan, the device id, and how much of today's allowance is
left. It is the counterpart to `--check`: that one separates "the app is
broken" from "the network is", and this one separates either from "today's
allowance is spent", which from the outside looks identical — no bubble
appears.

The service that issues and renews those tokens, and takes the payments, lives
in [`service/`](service/). It runs locally with no domain and no payment
processor — see its README.

## Building an installer

Only macOS needs one. Linux ships as the executable itself — `cargo build
--release` produces it, `linux/install.sh` puts it and its launcher under
`~/.local`, and there is no signing, notarization or store to satisfy on the
way. Windows ships as an executable too:

```powershell
powershell -ExecutionPolicy Bypass -File release.ps1   # -> bubbleTranslate.exe
```

which builds `x86_64-pc-windows-msvc` with a static C runtime, redraws
`windows\bubbleTranslate.ico` and links it in, so the result is one file that
runs on any Windows 10 or 11 — natively on x64, and under emulation on an ARM64
machine, which is why there is no separate ARM build. It is unsigned unless
`SIGN_THUMBPRINT` names a certificate; see the script's header.

Everything below is about the DMG.

```sh
./release.sh          # -> bubbleTranslate.dmg
```

Drag-to-Applications layout. The published DMG is signed with a
`Developer ID Application` certificate and notarized, so it opens with no
warning. `release.sh` finds both on its own: the first Developer ID in the
keychain, and the `bubbleTranslate-notary` profile if it has been stored. Set
`SIGN_IDENTITY` / `NOTARY_PROFILE` to choose others. Without them the app is
ad-hoc signed, the DMG still installs, and Gatekeeper blocks the first launch
until it is cleared once — and its "Read me first" says how.

Setting it up on a release machine, once:

```sh
xcrun notarytool store-credentials bubbleTranslate-notary \
  --apple-id you@example.com --team-id TEAMID --password <app-specific-password>

SIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" \
NOTARY_PROFILE=bubbleTranslate-notary \
./release.sh
```

**This app cannot ship on the Mac App Store.** Store apps must run in the App
Sandbox, which forbids all three of its capture mechanisms — Accessibility
reads of other apps, system-wide event taps, and synthesized keystrokes. A
sandboxed build would launch and capture nothing. Direct distribution is the
route for a tool that reads other applications.

## How it reads the selection

This is the part that is genuinely different per platform, and the differences
are worth knowing about because they decide which applications work.

### Linux

Nothing is captured and nothing is synthesized: selecting text already
publishes it, and the desktop is asked for it.

| Session | How | Works? |
|---|---|---|
| X11, any desktop | The primary selection, watched with XFixes | Yes |
| Wayland — Hyprland, sway, KDE, COSMIC, river | `wlr-data-control` | Yes |
| Wayland — GNOME | Nothing available | No |

Wayland ties clipboard access to keyboard focus on purpose, and a translator
that watches selections in *other* windows is never the focused client. The
`wlr-data-control` protocol exists for exactly this case — it is what clipboard
managers use — and every compositor above implements it except GNOME's. On
GNOME's Wayland session no application can read another's selection at all;
bubbleTranslate says so in its window rather than appearing to work, and the
translate box and the command line still do.

Note that the session type decides this, not the toolkit: running as an X11
client under XWayland does *not* work around it, because the compositor guards
the bridged selection behind the same focus rule.

**Applications that publish nothing.** GTK, Qt, Firefox, Chromium, Electron,
terminals and PDF viewers all publish a primary selection. A few programs draw
their own text and publish none — bubbleTranslate's own window among them. For
those, turn on **Also translate on copy (Ctrl+C)** under Behaviour: copying is
the one gesture that always reaches the desktop.

On Hyprland, holding the trigger key while selecting also tries a copy when
a browser or VS Code publishes no selection. This includes Codex in VS Code.
VS Code uses Ctrl+Insert, so its integrated terminal does not receive Ctrl+C;
the previous clipboard contents are restored after capture.

**Workspaces.** The bubble asks to appear on every workspace with
`_NET_WM_STATE_STICKY`, which X11 window managers honour. wlroots compositors
do not implement it for X11 clients: there the equivalent is a *pin*, a state
the compositor holds rather than a property a window can set on itself. So on
Hyprland the app asks over `hyprctl` instead, once per time the bubble is shown
— the pin does not survive the window being hidden, and a bubble that only
appears on the workspace it was first shown on is the kind of failure that
looks like the translator has simply stopped working.

Nothing to configure; it happens on its own. If it ever cannot — the trace says
so with `BUBBLETRANSLATE_DEBUG=1` — the same thing in config form is:

```
windowrule = pin, class:^(bubbleTranslate)$, floating:1
```

**Scaling.** On a scaled display the compositor and the X server describe the
same screen differently — 2× against 2.33× on the laptop this was written on —
which would make the text larger than every other window and put the bubble
somewhere other than the cursor. The two are measured and reconciled at
startup. **Interface scale** in the main window is the dial on top of that, for
desktops that simply run denser than macOS.

### macOS

Two strategies, in order:

1. **Accessibility API** — asks the focused element for `AXSelectedText`.
   Instant, and it never touches your clipboard. Works in native apps, Safari,
   and most text fields.
2. **Synthetic Cmd+C** — posts a command-C and watches the pasteboard's change
   count. Terminal.app, PDF viewers and Electron apps expose nothing over AX
   but copy fine, so this is what makes "anywhere" literal. Your previous
   clipboard **text** is restored afterwards; a copied image or file reference
   is not.

Set `clipboard_fallback = false` in the config to disable strategy 2.

Only gestures that actually finish a selection trigger a capture: a drag longer
than a few points, a double/triple click, shift+arrow navigation, or Cmd+A. A
plain click never does — otherwise strategy 2 would fire a copy on every click
in the OS.

### Windows

The same shape as macOS, for the same reason: nothing on Windows publishes a
selection, so it has to be asked for at the moment a gesture ends.

1. **UI Automation** — asks the focused element for its `TextPattern`
   selection. Instant, and it never touches your clipboard. Win32 edit
   controls, RichEdit, WPF, WinUI, Office, Firefox and Chromium-based browsers
   all answer it.
2. **Synthetic Ctrl+C** — presses the chord with `SendInput` and watches the
   clipboard sequence number. PDF viewers, Java applications and anything that
   draws its own text say nothing over UI Automation but copy fine. Your
   previous clipboard **text** is restored afterwards; an image or file list is
   not.

`clipboard_fallback = false` disables strategy 2 here too.

The gesture filter is the same — a drag, a double or triple click, shift+arrow,
or Ctrl+A — but two details are Windows' own. A low-level hook is never told
about a double-click, because Windows synthesizes that later for the window
being clicked, so the clicks are counted here against your own double-click
speed. And whatever key is held for the trigger is released before the
synthetic copy and pressed back after: with Shift still down, Ctrl+C would
arrive as Ctrl+Shift+C, which is "inspect element" in every Chromium browser.

Nothing here needs a permission. The one thing it cannot reach is a window
running as administrator — see [Windows — from the .exe](#windows--from-the-exe).

## Translation backends

Three, tried in order until one answers:

| # | Provider | Key needed | Notes |
|---|----------|-----------|-------|
| 1 | Google   | no  | Unofficial `translate_a` endpoint. Fast and free; rate-limits per IP and can answer a burst with an HTML captcha page. Falls back to a mirror host and one retry before giving up. |
| 2 | MyMemory | no  | Detects the source itself (`Autodetect`). ~5k chars/day anonymous, ~50k with `mymemory_email` set. Rejects text over 500 bytes, so long selections skip straight past it. |
| 3 | DeepL    | yes | Best quality where it has the language. Skipped entirely unless `deepl_api_key` is set. Free keys end in `:fx` and are routed to `api-free.deepl.com` automatically. |

When every provider refuses, the bubble lists each one's reason rather than a
generic failure.

## Checking the backends

```sh
./target/release/bubbleTranslate --check                # probe all three
./target/release/bubbleTranslate --translate "merhaba"  # run the chain once
```

Neither opens a window or needs any permission, which is how you tell a backend
problem apart from a capture problem. The same probe is available in the main
window under **Providers › Test providers**.

To trace the whole pipeline stage by stage:

```sh
pkill bubbleTranslate
BUBBLETRANSLATE_DEBUG=1 ./bubbleTranslate.app/Contents/MacOS/bubbleTranslate
```

Each stage logs one line (`mouse-up`, `capture`, `translate`), so a selection
that produces no bubble can be traced to the gesture filter, the capture, or
the provider chain.

## Config

`~/Library/Application Support/bubbleTranslate/config.toml` on macOS,
`~/.config/bubbleTranslate/config.toml` on Linux. Written on first run.

```toml
target_lang = "en"          # what to translate into
source_lang = "auto"        # or a fixed code
providers = ["google", "mymemory", "deepl"]
deepl_api_key = ""
mymemory_email = ""         # raises the MyMemory quota
license_key = ""            # Pro key; the signed token it buys lives elsewhere
auto_translate = true       # bubble on selection
dictionary = true           # a single word also lists its other meanings
trigger_key = "alt"         # hold this while selecting; "always" for no key
min_chars = 2
max_chars = 4000            # keeps a stray Cmd+A out of the queue
debounce_ms = 180           # settle time before reading the selection
clipboard_fallback = true   # macOS only: synthesize Cmd+C when AX is empty
watch_clipboard = false     # also translate on copy, for apps with no selection
auto_hide_secs = 12         # 0 = stay until closed; pauses while hovered
font_size = 15.0
ui_scale = 1.0              # whole-interface scale, on top of the display's
usage_ping = true           # anonymous usage/error counters and presence, every 5 minutes
```

Target language, auto-translate, the trigger key and the DeepL key are also
editable from the bubble's ⚙ menu. Changing the language re-translates the text
already captured.

### The trigger key

Text gets selected all day for reasons that have nothing to do with translating
it, so by default the bubble only appears for a selection made with **Alt**
held — **Option** on macOS. Shift was the default until this one, and a saved
config keeps it: only new installs start on Alt. Shift held through a click
extends the selection already there, so a double-click with it could select
from the old selection to the new word; Alt leaves a drag and a double-click
selecting what they would without it. Any of `shift`, `ctrl`, `alt` or `super` will do — Control, Option and
Command on macOS — and `always` restores the old behaviour of translating every
selection.

Holding the key at either end of the gesture counts: taking it before the drag
starts and letting go before the button comes up are the same request. A copy,
when `watch_clipboard` is on, is never gated — it is already a deliberate
gesture with a key in it.

**Where the key is read from.** No Wayland protocol tells an unfocused
application which keys are down — the same omission that hides the pointer, and
a deliberate one: an interface for that is an interface for writing a
keylogger. So the answer is looked for in three places, in this order, and the
first one that will say wins:

| Session | Asked | Needs |
|---|---|---|
| macOS | the event tap, which carries the modifiers on every event | nothing beyond Accessibility |
| X11 | the X server, on the same query the drag already makes | nothing |
| Hyprland | the compositor's own IPC — `hl.is_key_down` over its socket | nothing |
| Other Wayland | the kernel, through `/dev/input` | membership of the `input` group |

Only the last row asks for anything, and only because nobody else on that
session will answer:

```sh
sudo usermod -aG input "$USER"   # then log out and back in
```

Until that is done the settings panel says the gate is not in force and every
selection is translated, exactly as before. What is read there is kept as
narrow as the job allows: only devices that have a Shift key, and only the
eight modifier keycodes, plus E so that Ctrl+Shift+E can be noticed — every
other key is dropped inside the read loop, and nothing else is stored or sent
anywhere.

### Translating from a keybinding

The other way round the same problem, and the one that needs no permission at
all: select the text, then press a key. A compositor will not say what the
keyboard is doing, but it will run a command on a key combination.

```sh
bubbleTranslate --translate-selection
```

It asks the running instance to translate whatever is selected right now and
exits; the bubble appears at the pointer as usual. Bind it in Hyprland with

```
bindd = SUPER, T, Translate selection, exec, bubbleTranslate --translate-selection
```

or in GNOME under Settings › Keyboard › Custom Shortcuts. This works on every
session, GNOME's Wayland included, and alongside whatever `trigger_key` is set
to.

On Windows the same command works, and the nearest thing to a keybinding is a
shortcut's own: make a shortcut to `bubbleTranslate.exe`, add
`--translate-selection` to its Target, and set **Shortcut key** in its
properties. The running copy does the work and the second process exits
immediately — which is also what happens if you launch the app twice, except
that a plain second launch means "show me the window" and brings the first
copy's window forward instead of starting a rival translator.

### Reading the screen on Linux

Ctrl+Shift+E dims the screen; drag a rectangle over any text, and what is
inside it is read by Tesseract and translated. Escape or the right button
cancels. On Hyprland the combination is bound in the compositor, so the window
underneath never sees it; elsewhere it is read from `/dev/input`, like the
trigger key. Where neither works, bind the same request yourself:

```sh
bubbleTranslate --read-screen
```

It works on every desktop. On X11 and on the wlroots compositors — Hyprland,
sway, river, Wayfire — the picture is taken directly. GNOME and KDE on Wayland
let applications have one only through the desktop's screenshot portal, so
there it is asked for that way: the first time, the desktop may ask whether
bubbleTranslate is allowed to take screenshots, and a desktop that will not
give one quietly opens its own screenshot tool instead, where the region is
chosen before it is read.

## Known limits

- GNOME's Wayland session cannot be watched at all; see above.
- On a Wayland session that is not Hyprland, the trigger key needs membership
  of the `input` group; without it the gate is not in force. A keybinding on
  `--translate-selection` is the alternative that needs nothing.
- A Linux session with no StatusNotifierItem host gets no tray icon, and there
  the main window is the only way back to the app, so closing it quits.
- On Windows, a window running as administrator cannot be read by a
  bubbleTranslate that is not: Windows blocks both the automation call and the
  synthetic keystroke, and there is no permission to grant.
- On Windows the bubble is an opaque card rather than a floating one with a
  shadow. Transparent windows there are composited as black wherever the
  graphics stack declines to blend them, and a translator that has to work on
  every machine cannot bet on the driver.
- Restoring the clipboard after a synthetic copy only preserves text.
- The bubble never takes keyboard focus (by design — otherwise the source app
  would drop its selection), so Esc is noticed where the app already watches
  the keyboard: everywhere on macOS and Windows, and on Linux through
  `/dev/input`, Hyprland, or an X11 session. On any other Wayland desktop
  without the `input` group, close it with ✕, let it auto-hide, or select
  something else. Esc still reaches the application underneath too.
- Keyboard-initiated selections anchor the bubble at the mouse pointer, not at
  the caret.

## Licence

All rights reserved. The source is public for transparency — so you can see
exactly what happens to the text you select — not for reuse. See
[LICENSE](LICENSE).
