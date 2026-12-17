# Changelog

What changed in each release of Glass. `glass update` (or the Glass app) installs the newest; every build is on [GitHub Releases](https://github.com/Ntarasiuk/glass/releases).

## Unreleased

### Mac

- **An update no longer leaves Glass stopped.** macOS could refuse to start the new version, and the updater still said it was running. It now checks that Glass came back, registers the service again if it didn't, and says so if that fails. This is in the installer, so updating from any version gets it.
- **Install with Homebrew.** `brew install --cask ntarasiuk/tap/glass`, then `glass setup`. `glass update` works as usual.

### Viewer

- **Screen readers say which app window is showing.** In the displays menu's Apps list it was only highlighted.

## 0.24.1

December 15, 2026

### Viewer

- **The on-screen keyboard no longer hides what you're typing in.** On a phone or tablet the page jumped and cut the picture off. Now the picture slides up until the spot you tapped (or the trackpad cursor) is above the keyboard, and back when it closes. With the keyboard up you can still zoom and pan to any part of it.
- **The picture comes back after the browser's graphics restart.** When Chrome on Android restarted its graphics process, the picture stayed frozen until you reloaded, though clicks still reached the computer. The viewer now draws on a fresh canvas.
- **Zooming no longer makes a working video decoder look stuck.** Changing the picture's size could restart a healthy decoder two seconds later, and after a few times leave the viewer on slower software decoding.

## 0.24.0

December 14, 2026

### Displays

- **Screens can sleep.** Glass kept the computer's screens on the whole time it ran, so they never slept or started the screensaver, even with nobody watching. Now only the computer stays awake (so you can still reach it), the screens sleep as usual, and they wake when you connect. While someone is viewing or recording, the screens stay on. To keep them on all the time, turn on Keep screens on (`glass config keep-screens-on on`, the Glass app or the admin page). Thanks to @j-edel.

### Linux

- **Fit this device works on X11.** On a desktop whose screen can be any size (Xorg's dummy driver, Xvfb, Xvnc: the usual setup on a headless server), the desktop takes your device's shape, turns with it, and goes back to its size when you leave. Screens that take no new sizes (xrdp's, a real monitor) say so. Thanks to @Elshad.

### Viewer

- **A stuck picture recovers.** If the device's video decoder stopped showing frames without reporting an error, the picture froze until you reconnected. After two seconds the viewer now starts a fresh decoder and asks for a new picture.

## 0.23.0

December 12, 2026

### Letting people in

- **Let someone in to watch only.** The prompt that asks whether to let a viewer in has **View only** next to Allow and Deny (also in the Glass app, the admin page, and `glass allow --view-only`): they see the screen, with no mouse, keyboard, clipboard or files.

### Viewer

- **Copy and paste files.** Files copied in Finder or Explorer on this device paste on the computer as files: paste into a folder there and they're copied in. Files copied on the computer are offered here as a download.
- **Sharper over WebRTC.** Opened from glassdesk.dev, the viewer asked the computer for a whole new picture every second, which kept restarting Sharp text's refinement. It no longer does.

### Windows

- **Closing Remote Desktop no longer strands Glass.** When Glass runs in a Remote Desktop session and that window closes (or its VPN drops), the session lost its screen: no picture, no pointer, no input. With the Glass service installed (`glass service install`), Glass now moves the session back to the computer's own screen, locked, as `tscon` would; without it, viewers are told what happened and how to fix it.
- **HDR displays look right.** On a Windows PC with HDR on, the picture was washed out or blank. Glass now maps it to ordinary colours at the brightness you set for SDR content in Windows.

### Security

- **Only let in viewers from your networks.** `glass config allow-from 192.168.1.0/24,100.64.0.0/10` turns away anyone connecting from other addresses before they can sign in. This computer is always allowed.

### Host

- **Lock when the last viewer leaves, and a plain wallpaper while viewed.** `glass config lock-on-leave on` and `glass config plain-wallpaper on`.

### Recording

- **Every display is recorded.** With All displays, each display goes to its own file ("… display 2.mp4"); before, only the first was recorded.

### Tunnels

- **`glass tunnel`.** Forward a port here to one on a computer you own (a database, a dev server, another machine on its network), on the tailnet or from anywhere. `--rdp` opens Remote Desktop to a Windows PC through it.

### Files

- **Transfers survive a lost connection.** A file being sent to the computer, or fetched from its file browser over a link from anywhere, carries on where it stopped after reconnecting instead of failing.

### Calls

- **Talk with the person at the computer.** The phone button starts a call: your voice on its speakers, its microphone back to you with echo cancellation. Mac hosts, owners only; the person there is told when it starts and ends.
- **See the computer's camera.** The camera button (Sound) shows its camera in a small window: a quick look at the room, from anywhere. Mac hosts, owners only; the person there is told, and the camera's light is on.

## 0.22.3

December 10, 2026

### Viewer

- **Sharp text works from anywhere.** Opened from glassdesk.dev, the viewer showed Sharp text as on but never asked the computer for it, so the picture stayed soft. It now turns on, and once the screen is still you get the same pixel-exact, full-colour picture as on your own network.
- **Low data.** Displays › Low data asks for a smaller picture (about 40% of the pixels, text still readable) on a slow or metered connection. It and Sharp text turn each other off.
- **Copies reach this device.** Text you copy with the mouse on the computer lands on this device's clipboard.
- **Trackpad mode reaches the edges.** The cursor gets to the picture's last row and column, so an auto-hidden Dock shows on a phone.
- **The zoom pill fades** on touch screens instead of covering the picture.

### Windows

- **Sharp text is sharper.** With it on, Windows sends fewer, finer frames on the same bandwidth, as the Mac does, instead of many blurry ones.

### Linux

- **The pointer follows a resized screen.** After the desktop changed size while streaming (xrdp, xrandr), clicks no longer land on the old size.

## 0.22.2

December 10, 2026

### Agents

- **Connect to a computer on your account.** `connect` in `glass mcp` takes a computer's name from your glassdesk.dev account (`list_machines` shows them) instead of a link: your browser opens, you confirm with your passkey, and the agent is in. The Mac running the agent must be signed in to your account, and the computer must have been added to it.
- **Agents you let in can run commands.** With Terminal commands on (Settings › AI agents, or `glass config agent-shell on`), an agent connected through an agent link or your account's passkey gets `run_command` too. Other agents from another device still never do.

## 0.22.1

December 9, 2026

### Agents

- **Agent links connect.** `connect` in `glass mcp` hung instead of reaching the computer through glassdesk.dev; it now connects in seconds, and gives up with a reason after 90 seconds if it can't.

## 0.22.0

December 9, 2026

### Agents

- **Agent links: an AI agent can use any computer, from any network.** Run `glass link --agent` on the computer and give the link to an agent running `glass mcp`: its new `connect` tool reaches the computer over WebRTC, no Tailscale or token needed. A link works once and expires in 15 minutes; `glass agents revoke all` cuts the agent off.

## 0.21.3

December 9, 2026

### Glass app

- **The app's viewer has the phone viewer's settings.** Displays and ⋯ open panels with switches and checkmarks, as on a phone, and the toolbar is grouped as the web viewer's. New there: stats on or off, a computer's full resolution, one app's window on its own, and a question before restarting Glass or the computer.

## 0.21.2

December 9, 2026

### Windows

- **The picture no longer freezes when a display goes away.** A display that sleeps or is re-attached comes back under a new name, and the viewer stayed on the old one. Now, as on a Mac, the viewer moves to the main display after a few seconds.

## 0.21.1

December 9, 2026

### Windows

- **A still screen sharpens.** A Windows computer's picture could stay blurry: frames sent while things moved, or when a viewer joined, are rough, and a still screen sent nothing better after them. Now, as on a Mac, a still picture is sent again a few times, each sharper, once the screen stops moving.

## 0.21.0

December 9, 2026

### Viewer

- **`@` from an iPhone's keyboard.** It sends `@` (and the other symbols on its 123 layer) without saying Shift, so `@` arrived as `2`. The viewer now presses Shift for a character that needs it on its key.
- **An agent's question can be hidden.** On a phone its card covered the screen, so you couldn't do what it asked. Hide shrinks it to its title; Show brings it back to answer.

## 0.20.0

December 8, 2026

### App links

- **Share one app, not the whole computer.** `glass link --app Figma` makes a link that opens just that app on a phone or tablet. The app gets a display of its own in the device's shape (out of the way of the person at the Mac), its windows fill it, and nothing else of the computer shows or can be reached. Turning the device resizes it. Add it to the Home Screen and it opens like an app, with the app's own icon and name. macOS.

### AI agents

- **`list_apps`** lists the apps open on the computer: their windows and which is in front.
- **`app_link`** makes an app link for the person to open (owner only).

### Viewer

- **App icons in the Apps menu.** Apps with several windows open to a list of them, instead of a row each.

### Linux

- **Type any character on X11**, including letters like ə or ş and emoji, not only what the keyboard layout has.
- **X11 capture pauses when nobody is watching.** On an idle xrdp session Glass used about one core; now under 1%.

## 0.19.1

December 7, 2026

### Viewer

- **Notifications are centred again** at the bottom of the screen. On phones they sat half off the left edge (the update offer's text was cut off).

## 0.19.0

December 6, 2026

### The Glass app, simpler

- **Setup asks one question first:** use this computer from your other devices, or get help from someone right now. Get help opens the quick-support window (a code to read out, nothing installed).
- **Setting up is automatic.** Glass turns itself on and starts at login, asks for the two macOS permissions (and moves on by itself once they're allowed), then shows a QR code. Three steps, no Tailscale step.
- **Tailscale is optional.** Without it, setup's QR code (and Home's new **Connect a device**) is a link that works from any network. Home only mentions Tailscale when this computer was using it. Settings shows it as one optional row.
- **Invite someone** (was Links): choose Use it or Only watch, and for how long; files, clipboard, asking each time and passkeys wait under More options. Links now work from any network by default (before, a link made without Tailscale pointed at this computer's localhost).
- **Get help with this computer** is on Home, any time.
- **Get Help can send a link**, not only read out a code: **Copy link** puts it on the clipboard to text or email to the person helping. It opens the same session, and they still need your OK.
- **Settings is one short page:** a **Glass is on** switch (off asks first), **Ask before connecting: Never · Guests · Everyone** (one choice instead of two switches), Tailscale, your account (only the actions that apply), what happens while someone's connected, notifications, and Appearance with a text-size picker and colour swatches. **Troubleshooting** (restart, set up again, logs, feedback) and **Advanced** opens when asked for: Reaching this computer, Signing in (access token in one row, Teams & SSO), Video (recording and its folder in one row) and Your own network, with rows that don't apply hidden.
- **A new setup asks before guests connect**, so a passed-on link still needs a yes. Existing settings aren't changed, and `glass setup --yes` doesn't do this (a headless computer has nobody to say yes).
- **Each switch lives in one place.** Home drops its Quick settings and account rows (it keeps one "Add to my account" nudge, and the privacy screen while someone's connected). AI agent switches are only on AI agents, which also gains Terminal commands.
- **The sidebar has six items:** History is now Recent on Connected, and Teams & SSO is under Settings › Advanced.
- **`glass setup` in a terminal matches:** it asks set up or get help first, uses Tailscale only if it's ready (one line if not, never a stop), starts at login without asking, and makes the iPad link by itself. `glass setup --yes` no longer lists a missing Tailscale as something still needed.
- The menu bar's and tray's **Copy link** is now **Copy address** (it copies this computer's address, not a link).
- **Every control works with the keyboard and VoiceOver.** The segmented choices, text sizes and colour swatches are real buttons now (Tab to them, Space to pick), and every switch and icon-only button has a name, so VoiceOver and agents can find "Privacy screen" or "Copy the token". Advanced and More options point down when open.
- **Cut off everyone asks first**, and only shows when someone has a link. Time left reads "26 days left", not "639 hours left".
- **`glass link` works from any network by default**, like the app. `--tailnet` keeps a link to this computer's own address; `--anywhere` still works.
- **The web console (`/admin/`) matches the app:** one column with Right now, Invite someone, Settings in plain words (Advanced folded away), your computers, and Teams & SSO and History folded away. Links work from any network by default.

## 0.18.0

December 5, 2026

### Claude Code, from any viewer

- **Chat with Claude Code on the computer you're viewing.** If the computer has Claude Code and is signed in, the toolbar shows Claude's mark: chats run there, on that computer's own subscription, in a folder you choose. Replies stream in, and Claude asks before acting; answer from any of your devices. Chats live on the computer, so they carry on when you disconnect. Owner only, wherever the terminal is allowed.
- **Ready to use the computer, no setup.** Each chat comes with Glass's tools to see and use the screen, whether or not you added Glass to Claude Code; the chat says if they didn't start.
- **Permissions and model can change mid-chat**, including Auto (asks only about risky steps) and Full access, which also allows what's waiting.
- **See only what matters.** A status line says what Claude is doing or that it's waiting for you; the tab title says "(Needs you)". Show every step, only failed ones, or just the replies.
- **Usage**: the 5-hour and weekly limits in Settings, with a warning near 90%. A notification when a long turn finishes.

### Viewer

- **Follow the agent.** When an agent works on the computer, the viewer zooms to where it acts and eases back out when it's done. Zoom yourself and it waits; turn it off in the agent bar.
- **Each machine's view is remembered** in the browser: the display you picked, sharp text, picture size, and Claude's settings and open chat.

## 0.17.1

December 4, 2026

- **Monitors stay on after Glass restarts.** "Fit this device" turns a Mac's monitor off and stands in for it; if Glass then stopped (an update, a crash, a restart) before putting it back, the monitor stayed dark until it was unplugged. Glass now writes down which monitors it turned off and turns them back on when it starts, and puts the displays back before it stops.
- **Fit this device on a closed MacBook.** With the lid closed and no monitor, macOS shows a stand-in display that vanishes when another appears and returns under a new number. Fitting failed, and the picture froze waiting for a display that was gone. Fitting now works there, and a stream whose display disappears moves to the main display within a few seconds. A fit that fails isn't retried on every reconnect.
- **The web viewer and console are rebuilt on ui-sdk components.** On a phone, settings open as a sheet of switches. A browser viewer on your account signs in with its passkey instead of asking for a token.

### Phones and tablets

- **Room for the status bar and home bar.** On an iPhone or iPad the picture now stays clear of them, so taps up there are the system's and the bottom of the screen can be reached (in the Home Screen app, iOS took those taps). On by default on iOS; … › This device › Room for system bars.
- **Screen edges.** Bring the picture in from the top, bottom and sides, as a TV's picture size does, with corner marks showing where it ends: … › This device › Screen edges.
- **Menus as cards on an iPad.** Machines, Displays, Mac shortcuts, ports, notifications and … open as a card of switches and rows with a check on the current choice, instead of a cramped menu; on a phone, as a sheet. Long descriptions wrap instead of being cut off.
- **Compact toolbar on a tablet or computer.** Each group as one button with a menu, as on a phone: … › This device › Compact toolbar.
- **The bell is for notifications only.** Smooth motion, keeping the screen awake, picture in picture, the clipboard and the rest moved to … › This device.

## 0.17.0

December 3, 2026

### Phones and tablets

- **Arrow keys, Esc and Tab above the on-screen keyboard.** iOS and Android keyboards have none of them; a row of them now rides on top of the keyboard while it's up. The arrows repeat while held.
- **The keyboard comes up by itself** when a text field on the computer gets the focus (a tap on a search box, Tab into a form), and goes away when it loses it, including fields inside web pages in Chrome, Edge, Brave and other Chromium browsers. Where the phone won't bring it up on its own, a Keyboard button does it in one tap. Turn it off under More › Keyboard for text fields.

### Agents

- **Fewer calls and fewer screenshots.** Clicks, keys, typing, `press`, `set_value` and `open` now answer with where the keyboard is (the app, window and focused field, with its text), so an agent often goes on without looking.
- **`batch`** runs several steps (click, type, keys, pauses…) in one call and says where it stopped if one fails.
- **`snapshot` with `find`** returns just the elements an agent is after, and every element says where it is in screenshot pixels, so it can be clicked without a screenshot.
- **`screenshot` with `marks: true`** numbers the front app's elements on the picture (box 7 is ref `e7`), on the display that app is on, skipping anything covered by another window.
- **`open`** opens an app or a web page directly (macOS). Agents from other devices can open only web links and apps their grant allows.
- **`run_command`** runs a shell command and returns its exit code and output. It's off until you turn it on: Glass app › Settings › AI agents › Terminal commands, or `glass config agent-shell on`. Only your own agents (`glass mcp`) get it.
- **Chrome's pages show up in `snapshot`.** Chrome 155 stopped building its page's accessibility tree for the switch Glass used; Glass now uses the one it still honors, and lets it go when unused so window animations come back.
- `press` on something that can't be pressed through Accessibility clicks it instead, when it's in plain sight.

## 0.16.2

December 2, 2026

- **Typing from a Mac into Windows with another keyboard layout.** The viewer sent which keys were pressed, so a Windows computer with a different layout (Croatian, German) typed what those keys mean there: `@` came out as `"`, and Y and Z swapped. A Mac viewer now sends the characters it typed, in apps and at the lock screen; Space, shortcuts and Option chords still go as keys. Thanks to @ddedic.

## 0.16.1

December 1, 2026

- **Netflix and Prime Video play on a Mac running Glass.** The Mac's screen was captured all the time, viewed or not, and DRM video goes black while anything captures the screen. Now it's captured only while someone is viewing or recording, and for 10 seconds after (so a reload reconnects at once); a new viewer's first picture takes about half a second longer. The screen-recording indicator in the menu bar goes out with it, and `glass status` says when capture is stopped for want of a viewer.
- **Linux stops sharing when nobody is watching.** The screens were captured from when Glass started, viewed or not: the desktop showed a share in progress all day, every frame of every monitor was copied, and each monitor's frames and encoder stayed in memory (around 100 MB for a 4K screen). Capture now pauses 10 seconds after the last viewer or recording, and the host lets go of that memory; the share you approved stays, so a viewer connecting doesn't bring the share dialog back. Agents' screenshots resume it for as long as they look.
- **Windows stops capturing when nobody is watching** too: no display is duplicated, and each display's frames and encoder are let go, until a viewer, a recording or an agent needs pictures.
- **Capitals and `?` from an iPad's on-screen keyboard.** It says a key was shifted without ever pressing Shift, so `?` arrived as `/`, `!` as `1` and `A` as `a`. The viewer now presses Shift for such a key and lets it go with it.
- **A 4K Mac display streams at 4K.** A Retina display in a scaled mode (a 4K monitor at "looks like 1920 × 1080") was captured at its size in points, half the pixels each way; so were windows and HiDPI virtual displays. They're now captured at the display's pixel size.
- **The Mac microphone driver loads.** The release packaged `GlassMicrophone.driver` readable only by its owner, so coreaudiod never loaded it and the viewer's microphone didn't appear on the Mac. New installs get the right permissions, and updating fixes a driver already installed.
- **`glass acl add` takes Tailscale logins without a dot**, like `alice@github`. A bare `@domain` still needs one, so `@github` can't mean every GitHub user.
- **HTTPS with Tailscale from the Mac App Store.** Its sandboxed CLI wrote the certificate into its own container, where Glass never found it. Glass now takes the certificate from the command's output and writes the files itself.
- **The Update button works on Windows.** It could say an update had started while nothing was installed: the PowerShell step it launched exited without running. `glass update` in a terminal was unaffected.
- **Open in the browser opens where Glass answers.** The Glass app's browser buttons could open the port-less link, which is another app's when something else has port 443, and put `https://` in front of a whole URL for a computer found on the network.

## 0.16.0

November 19, 2026

### Over a VPN into your network

- **A VPN into your network now works like being on it: no Tailscale needed.** With any VPN that routes to the network, the Glass app opens your computers at the addresses they have there.
- **The Glass app remembers the computers you open.** Machines → Opened before lists each one and whether it answers from where you are now. Over a VPN nothing announces itself, so this is where your home computers are when you're away: one click, with the pass they already gave this device. Forget removes one.
- **Open any computer by its address.** The field under Machines takes `192.168.1.20` (or a name, with a port if it isn't 8080) as well as a link. The address is on that computer's Home, under This network or VPN.
- **An address is only where to look.** A remembered computer has to prove it's the same one before the app shows it a pass or a token: its own key signs the certificate the connection is pinned to, or its certificate is for its name. On someone else's network, whatever has that address gets nothing.
- **A new address doesn't lose a computer.** When the router gives a remembered computer another address, the app looks it up by the name it has on that network's DNS (the one it was typed by, or the one it says it has) and connects there once it proves it's the same computer. A name like `studio.attlocal.net` works in the address field too.
- **A device you let in stays in while it's used.** The pass from "Let in" (or from your passkey) now runs 30 days from each visit instead of from the first, so a computer you open regularly doesn't ask again while you're away and nobody is there to say yes. Unused for 30 days, or revoked under Links, it ends as before. Passes from links, single sign-on and LDAP still end when they were set to.
- A device on a VPN may ask to be let in, like one on the same subnet: the person at the computer (or a phone with notifications on) sees that it's from another private network and allows it. Public addresses still can't ask. `glass config nearby off` stops it.
- Home shows this computer's own network address when it has no Tailscale name, instead of `http://localhost`, and setup no longer reads as if Tailscale were required.
- Browsers still need HTTPS, which an address on a private network doesn't have: for an iPad over a VPN, use a link from anywhere (it connects directly through the VPN) or Tailscale.

### Smoother on fast screens

- **120 fps on a light screen too.** Typing or moving a window never raised the bitrate past where it started (4 Mbps), and 120 fps needs 10, so a 120 Hz viewer got 60 however good the link. While frames come back with no queue the bitrate now rises gently to 12 Mbps, and no further on that alone.
- **The fastest screen watching sets the frame rate.** A 60 Hz viewer joining no longer drops a 120 Hz one to 60; its own link still sets its own bitrate.
- **The Glass app asks for 120 fps on a fast screen** (a ProMotion MacBook, a 120 or 144 Hz monitor), as the browser does. It used to always get 60.
- **Linux at 120 fps with the GPU** (`GLASS_ENCODER=gpu`, VA-API or NVENC). OpenH264 stays at 60, and the encoder no longer works on frames a monitor faster than the frame rate repaints.
- Sharp text on a fast link runs at 60 fps instead of 30.
- How many frames may be on their way follows the frame rate: at 120 fps it counted half the time it should, and held capture back on any link with a real round trip. A held capture also looks again every 2 ms instead of 8, and on a Mac a frame a little too early goes when it's due instead of up to 83 ms later.
- Frame acknowledgements say how long the viewer took to decode and draw, so a slow decoder isn't taken for a slow network and the bitrate isn't cut for it.
- **No stall every 7.5 seconds at 120 fps.** The keyframe H.264 needs before its frame counter wraps came every 900 frames: every 15 s at 60 fps, every 7.5 s at 120, each one a pause of its size on a slower link (about 140 ms on 10 Mbps). It now goes the next time the screen is still (and nothing is on its way to a viewer), where nobody sees it: on a Mac, and with the GPU encoders on Linux and Windows. OpenH264, whose counter runs much longer, makes one every 15 s at any frame rate.
- **Windows reads back only what changed.** Each frame copied the whole screen from the GPU (8 MB at 1080p); it now copies just the regions Windows says changed, and converts to NV12 in one pass.
- `bench/run.mjs --fps 120` measures 120 fps (headless Chrome animates at 60, so the viewer never asked for more).

### Fixes

- **Links from anywhere open in the browser again.** A browser's connection offer had outgrown what glassdesk.dev would pass on, so it was dropped and the page said the computer didn't answer. glassdesk.dev now takes much larger offers (and says so if one is still too big), and the browser sends about 40% less, listing its network routes once instead of once per screen.

## 0.15.3

November 16, 2026

- **The Glass app's access-token field can be clicked and typed into.** When a computer asked for its token, the screen area behind the field took every click and keystroke, so nothing could be entered. The field now has the keyboard as soon as it appears, and the keys go to the other computer only once its screen is showing.
- **Machines always shows On this network.** With nothing found the section was hidden, so it looked as if it wasn't there; it now says what a computer needs to appear (Glass 0.15.2 or newer, the same network, no VPN in the way).
- The same prompt says how to use your passkey instead: update Glass on that computer and press Let your passkey open this computer on its Home page.

## 0.15.2

November 16, 2026

### Computers on the same network

- **Glass finds the other computers on your network by itself: no Tailscale, no address to type.** A host announces itself the way a printer does (mDNS, `_glass._tcp`), and the Glass app lists what it hears under Machines → On this network. `glass nearby` lists them in a terminal.
- Being found isn't being let in. The first time you connect, the person at that computer sees which device is asking and allows it (the prompt on screen, the Glass app, or `glass allow`); the device then keeps its own pass for 30 days, like one a link gives, listed under Links to revoke. Only a device on the same subnet can ask; a "no" keeps that address from asking again for ten minutes, and one device asks at a time. Your tailnet devices, the token and links work as before.
- `glass config nearby off` (or Settings → Found on this network) stops both the announcing and the asking. Turning guest links off by policy stops the asking too.
- Connecting from the browser to a computer that isn't on your tailnet still takes a link: browsers need HTTPS, which a bare network address doesn't have.

### Your account, in the Glass app

- **Sign the Glass app in to your glassdesk.dev account and it lists your account's computers, to open from anywhere in the app's own viewer.** Press Sign in with a passkey (Home, Machines or Settings): your browser opens, where your passkey is, and you say yes. Machines → On your account then shows each computer and whether it's online. In a terminal: `glass account sign-in`, `glass account list`, `glass account sign-out`.
- The app's sign-in can only read that list: no details, no actions, no changes to the account. The website shows which apps are signed in, to sign any of them out.

### Your passkey opens your computers

- **The Glass app opens your computers with your passkey, no access token.** Adding a computer to your glassdesk.dev account (Add this computer in Glass, or `glass account add`) also pins the account's passkeys on that computer. Connect to it from the Glass app on another computer and your browser opens for a passkey confirmation (your fingerprint, face or PIN); the screen then opens, and that app keeps a pass for 30 days.
- The computer checks the passkey's signature itself, against what it pinned from a link made on the computer: glassdesk.dev passes the signed yes along and can't make one. A device let in this way is a guest, as with a link (screen, keyboard, files, clipboard); the access token still gives full access.
- A computer that was on your account already pins nothing until you press Add this computer on it again (Home shows "Let your passkey open this computer"). Until then, and for computers on older versions, the app asks for the computer's access token once and remembers it.
- `glass config account-open off` (or Settings → Your passkey opens this computer) turns it off; `glass account remove` forgets the pinned passkeys.

### The Glass app

- **Home starts with your computers.** Sign in to your glassdesk.dev account, or add this computer to it in one click: Glass makes the one-time link and opens it, and you sign in there with a passkey (Reach from anywhere goes on if it was off). Once the app is signed in, it knows whether this computer is on the account already. Next to it: the command that sets Glass up on another computer, to copy; the computers found on this network, to connect to; Machines; and a link for someone else.
- Settings is in order: Who can connect (with the access token and your account, to add or remove this computer), While someone's connected, Video and recording, AI agents, Notifications, Appearance (text size and the viewer's name and colour), Network, and Glass (version, service, logs, feedback, turning it off). Nothing was removed.

### Fixes

- A host with a Tailscale certificate starts again: the certificate check added after 0.15.0 only read keys in PKCS#8 form, and `tailscale cert` writes them in SEC1.
- **A host that ran for more than two weeks without `--cert` couldn't be connected to until it was restarted.** Its self-signed WebTransport certificate (which browsers accept for 14 days at most) is now renewed while the host runs, by the wall clock so a sleeping computer doesn't miss it; sessions carry on, and an open page picks up the new one.
- A guest told no for good no longer sees "You're in" or gets offered "Ask again" with a pass that's gone.
- A decoder fallback chosen with `?decoder=` stays across loads instead of repeating the decoder's errors each session.

### Reliability

- States that could get stuck, race or outlive what they belonged to, in the host and the viewer: sessions, approvals, agents (a stopped agent stays stopped until allowed), files, game controllers, the microphone, WebRTC and notifications. A drag always lets go of the button.
- **Mac:** a capture that's replaced goes live only once the new one has started, so a failed start keeps the picture; window streams that end restart; a capture stopped from the Mac's recording indicator stays stopped until a viewer picks again. Held keys and the pen are released when a session ends.
- **Windows:** the sign-in screen's helper and the host's encoders hand over on a keyframe; a hardware encoder that fails falls back for that display and is tried again later; the service and the tray app restart themselves with a growing wait.
- **Linux:** a screen share that ends can be got back (it rejoins and restores the layout), the share dialog no longer blocks listing monitors, sound reconnects, and paste keeps a held Ctrl.
- glassdesk.dev: a host's signed request works once, and claim links can't be used twice by two browsers at the same moment.

### Linux

- **NVIDIA GPUs encode with NVENC**, next to VA-API: `GLASS_ENCODER=vaapi`, `nvenc` or `gpu` (the first that works). On a 3440x1440 screen at 60 fps it took about a quarter of a core, against one and a half for OpenH264 at half the size.
- The host no longer links GStreamer, so it starts on computers without it. When the GPU is asked for and something is missing, startup says what and the command that installs it for your distribution, and Glass encodes with OpenH264.
- VA-API: a viewer joining or recovering gets a real keyframe at once instead of waiting for the next periodic one.

## 0.15.1

November 16, 2026

Security fixes. Update if you run Glass on Windows.

- **Windows:** a viewer waiting to be let in could run commands on the host with a crafted device name. When Glass asks the person at the computer first (`glass config ask-guests on`, `ask-everyone on`, or a link made with `--ask`), the name went into the prompt's PowerShell with a curly quote PowerShell reads as the end of the string. Every string Glass hands PowerShell now has all its quote characters escaped.
- **Windows:** a guest sending files could save them outside Downloads, on another drive, with a name like `D:/folder/file`. A `:` in a sent name now becomes `_`.
- Device names shown in prompts and the viewer list lose invisible characters (text-direction overrides, zero-width spaces) that could make one device look like another.
- The browser log the page sends (`POST /log`, which needs no sign-in) is capped per request and starts over past 8 MB, so it can't fill the disk.
- **Windows:** links Glass opens (the tray's Open logs, setup's Tailscale pages) go straight to the shell instead of through `cmd /C start`.

## 0.15.0

November 11, 2026

### Connect from the Glass app

- **Connect to your other computers right in the Glass app, on a Mac or Windows PC.** Machines → Connect shows the computer's screen in the window, no browser: the same QUIC datagrams the web viewer gets; on a Mac decoded in hardware straight into what the window draws. H.264, HEVC and HEVC 4:2:2 for sharp text, on Windows too where it has an HEVC decoder (the HEVC Video Extensions): each is offered only once a sample frame has decoded.
- Everything the web viewer does is there: every display (one, all side by side as they're arranged, or live previews to switch with), a single window, sound, the microphone, sharp text, files both ways (drop them on the screen; theirs land in Downloads), a file browser, a terminal, chat, drawing on the screen, what's playing, game controllers, privacy mode, fit to the window or use it as another display, recording, restart and update, answering an agent's questions, and links made with `--passkey` (the app keeps its own passkey, unlocked with Touch ID or Windows Hello).
- Beyond the browser: the keyboard can be captured, so system shortcuts go to the other computer (⌘Tab, ⌘Space and Mission Control on a Mac, the Windows key and Alt+Tab on Windows; ⌃⌥⎋ or Ctrl+Alt+Esc lets go; a Mac needs Accessibility for Glass), the mouse too for games. ⌘Q still quits Glass. On a Mac the pointer is the Mac's own, in the other computer's shapes, so it never lags. Copy on one and paste on the other with nothing to press. The speaker opens what's playing there with its controls, a volume slider and mute. Several computers stay open at once, switched from the sidebar; ⌘ as Ctrl, sound and its volume are remembered for each computer. End closes the session.
- Machines → Open a link takes a link someone sent you, including ones that work from anywhere (over WebRTC, through glassdesk.dev, the host's answer checked against the link's key).

### The Glass app

- Text can be made bigger (or smaller): View → Bigger Text and Smaller Text, ⌘+ / ⌘− / ⌘0 (Ctrl on Windows), or Settings → Appearance. The whole window grows with it, from 12 to 24 pt, and Glass remembers it.

### Windows

- Viewers can type into Windows' own credential prompts (such as "verify your account password" or a Windows Hello PIN) when the secure-desktop service is installed: input goes through it whenever the window in front is out of the host's reach, not only when it's elevated.
- Pages from a Windows host load seconds sooner: the computer's network addresses (for Wake-on-LAN) are read in the background and kept, not by running PowerShell on every page load.
- The Glass firewall rule follows `glass config bind`. `tailscale` allows only 100.64.0.0/10 and fd7a:115c:a1e0::/48. A loopback-only bind removes the rule. The default listen address is unchanged: private networks, any remote address. `glass setup` and `glass service install` apply it. An elevated `glass config bind` applies it; otherwise Glass says to run `glass setup`. A silent install or upgrade restores the saved scope; with none saved it restores the older private-network rule, and a firewall failure does not stop the install. One existing Glass rule is updated in place; several rules with that name are replaced by one. A failed update of a single rule leaves it as it was. The any-address fallback is not stored, so a later `glass service install` with no scope leaves that copy's rule alone. A saved loopback scope adds no rule and says so. `glass uninstall --everything` clears the saved scope only when Glass is not installed for everyone; a full MSI uninstall clears it.

### Reliability

- If Glass starts before Tailscale, as it can at boot, it no longer stays on plain HTTP and out of reach of the tailnet until someone restarts it. For five minutes it watches for Tailscale, then restarts itself with its HTTPS certificate as soon as nobody is connected. On Windows this covers the background app and the sign-in screen; on macOS and Linux, the background service once `glass setup` has run again. `glass` run in a terminal stays as it is.
- The picture no longer freezes while you're using a page the browser wrongly reports as hidden (Edge on Windows did this under an always-on-top overlay, for minutes at a time). Input now counts as the page being on screen: video keeps going, and resumes if it had paused. A tab that's really in the background still pauses as before.

### Mac

- The menu bar icon no longer turns black while someone is viewing, which left it nearly invisible next to white icons on a dark menu bar. It now matches the other icons in any menu bar, and shows macOS's screen sharing symbol with the count.

## 0.14.0

November 4, 2026

### Faster on slow links

- **The first picture on a slow link usually takes about a second, not ten.** Lost video fragments are sent again instead of whole new keyframes piling onto a full queue. A new viewer's first keyframe goes out at its screen's size, and viewers far away start at a lower bitrate and climb quickly. Sharp text turns on after the first picture.
- Sound from the computer takes about a tenth of the bandwidth: browsers that can decode Opus (Chrome, Edge, Firefox, Safari 26) get it as Opus at 96 kbps instead of 1.5 Mbps of raw audio, so on a slow or relayed connection (a car's browser) sound no longer crowds out the picture. Older Safari keeps getting raw audio.
- On a slow or lossy link, the picture no longer sticks waiting for a keyframe: while a viewer's connection is still busy with the last frames, Glass waits before capturing the next one, and that frame then carries everything that changed. Fewer frames get through, but none are dropped.
- On a slow link, below 3 Mbps frames may be coarser so they fit, instead of huge ones holding up everything behind them; a still screen sharpens afterwards. On Windows and Linux hardware encoders, no single frame takes much more than its share of the bitrate.
- A still screen sharpens without slowing down what comes next on a slow link: on the Mac, Glass refines it a few times (fewer and smaller the lower the bitrate) and only once the frames before have arrived, instead of re-sending the whole picture a dozen times a second for 3 seconds.
- The viewer tells Glass when each frame is on screen. Glass uses that to send the next frame only when there's room, and to set the bitrate ten times a second from how long frames take to arrive and how much gets through: it backs off before a queue builds, and finds a fast link's rate within a second or two. It can go as low as 0.25 Mbps when that's all the link carries, but a keyframe arriving, a hidden tab, or the delay swings of a phone network don't count against it. Older viewers keep the once-a-second adjustment.
- Viewers whose browser can't take WebRTC video (a Tesla's, for one) on a slow or relayed connection get a steadier picture: Glass keeps about a tenth of a second of video waiting and lowers the bitrate to what the link carries, instead of queuing most of a second and dropping frames in bursts.

### Security

- Web pages on other sites can no longer drive or read your computer through a browser on one of your devices. Glass answers only for its own names (its tailnet name, IP addresses, localhost; `glass config allowed-hosts` adds more), so a site can't point its own domain at it (DNS rebinding), and it turns away requests and WebTransport sessions from other sites' pages (`glass config allowed-origins` lets one in). A refused request gets a 403 that says why. `POST /agent/v1/act` now needs `Content-Type: application/json`.

### Using the remote computer

- On a Mac or Windows PC, the pointer moves with your mouse at once instead of trailing it by the connection's delay, and moving it no longer costs a video frame: your browser draws it, at the size the screen is shown. When someone or something else moves it (another viewer, an agent, the person at the computer) you still see where it is. It stays in the video while it's needed there: during a recording, in trackpad mode, for an older viewer, and on Windows while an agent works. Linux keeps the pointer in the video.
- Scrolling keeps up with your fingers on a phone or tablet: two-finger and wheel scrolling move the remote content as far as they move it on your screen, whatever size the remote display is shown at (before, a Mac shown at a quarter size scrolled about four times too slowly). On a Mac, slow trackpad scrolling no longer gets lost to rounding, and apps scroll as smoothly as with a trackpad.
- Chinese, Japanese and Korean input methods, emoji, and accented letters from a phone or tablet keyboard now type on the remote computer (before, they were dropped). On Linux hosts, characters a US keyboard doesn't have still can't be typed.
- The file browser downloads folders: select one and press Download to get it as a zip, made as it downloads (nothing is staged on the computer, however big the folder). On the computer's own page you can also drag a folder out. Symlinks inside the folder are left out.

### Agents

- Agents can record the screen (`record`): for some seconds, or started and stopped by id. It's the video Glass already encodes, saved as an MP4 without re-encoding, at most 10 minutes. The agent gets the MP4 back (when it's 20 MB or less) and its path on the computer; recordings are removed after a day.
- Agents' `wait_for_change` follows what capture says changed instead of comparing small screenshots, so a caret, a spinner or one text field changing counts. It waits for the screen to settle (`idle_ms`), or for a change first (`change`), in part of the screen if asked (`region`). Screenshots and actions return a `seq` that a wait takes as `since`, so a change that happened before the wait isn't missed. A Mac display no viewer is watching is followed while an agent uses it, and stops a minute after.

### Reliability

- If macOS's screen capture service stops answering (it can after Glass restarts), Glass restarts it and carries on, instead of hanging with no picture until someone restarts the Mac. Tailscale commands Glass runs at startup time out instead of holding it up.
- Letting someone in after more than 10 seconds no longer leaves them with a picture but no mouse or keyboard.
- `glass support` on a computer already running Glass shares through it, instead of starting a second copy that fought it for the screen (the picture froze in one of them). Ending support removes the helper's access and nothing else.
- If `glass support` is closed without ending the session (killed, crashed), Glass removes the helper's access within seconds.
- Your own tailnet devices connect without a token even when Tailscale isn't ready when Glass starts (common right after signing in to Windows). Glass checks again on the next connection and then remembers the owner. For a minute and a half after startup, a viewer who didn't bring a token or a link reconnects instead of seeing the token screen.

### For developers

- `bench/` measures frame rate and end-to-end latency on a test host (no screen capture) through LAN and slow shaped links, to catch regressions. See `bench/README.md`.

## 0.13.1

November 3, 2026

### Windows

- Glass has its icon on Windows: the app's window, its taskbar button and Alt+Tab, the programs in Explorer, the Start menu and Settings › Apps. Before, most of them showed Windows' blank icon.

### Website

- glassdesk.dev shows Windows visitors the PowerShell install command (`irm glassdesk.dev | iex`), with a switch to the Mac and Linux one. The Mac and Linux installer, run from Git Bash or WSL on Windows, points to it instead of installing the wrong build.

## 0.13.0

November 3, 2026

### Windows host (beta)

Glass now runs on Windows 10 (2004 or newer) and 11, on x64 and Arm. In PowerShell:

```powershell
irm glassdesk.dev/install.ps1 | iex
```

That installs it for your user, no administrator needed. For installing on every computer you manage there's an MSI (`msiexec /i glass-….msi /qn`) and Group Policy settings.

- Every display, with the pointer, or one window on its own. Mouse, keyboard, scroll, pen, and game controllers (with ViGEmBus).
- Copy and paste both ways (text, rich text, images); sending files and the file browser; recording; one-time links; chat and notifications; the computer's sound.
- With `glass service install`: the lock screen, UAC prompts, elevated windows and Ctrl+Alt+Del, and **signing in from the viewer after a restart**, with the same page going from the sign-in screen to your desktop.
- AI agents: screenshots, clicks, keys and typing any text.
- The viewer's microphone through VB-CABLE (Glass opens its installer).
- Updating (`glass update`, or the install command again) also updates the secure-desktop service, with one Windows permission prompt, so the lock screen keeps working.

It's a beta: tested on Windows 11 in a VM, not yet widely on real PCs, and the programs aren't code-signed yet, so SmartScreen may warn before the installer runs. [Report problems](https://github.com/Ntarasiuk/glass/issues).

### People on your tailnet

- `glass acl add friend@gmail.com` (or `@domain`) lets that person's Tailscale devices in without the token, as a guest with the rule's limits. Before, only your own devices skipped the token.
- `glass config tailnet-members on` (or **Let everyone on this tailnet in** in the app) lets everyone on the tailnet in as a guest. Off by default.

### Also

- The viewer's stats show how loud the sound reaching it is.

## 0.11.1

November 2, 2026

### Clipboard from iPad and iPhone

- ⌘V on an iPad with a keyboard now pastes what's on the iPad, as it does elsewhere. Before, Safari didn't hand Glass the clipboard, and the Mac pasted whatever was already on its own.
- Sync clipboard now works in Safari too (turn it on in the menu): when you come back to Glass after copying in another app, a Send button puts it on the Mac's clipboard. Safari asks you to tap Paste to confirm; Chrome and Edge still send it without asking.

## 0.11.0

November 2, 2026

### Linux on ARM

- Glass now runs on ARM64 Linux (aarch64) as well as x86_64: ARM laptops and desktops, cloud servers, or a Raspberry Pi with a recent distribution. Like the x86_64 build it needs Wayland and glibc 2.39+ (Ubuntu 24.04+, Fedora 40+, Arch). The same one-liner installs it, and quick support (`glassdesk.dev/help`) runs there too. Thanks [@Elshad](https://github.com/Elshad) for asking ([#101](https://github.com/Ntarasiuk/glass/issues/101)).

### Fit this device

- Fitting now gives your iPad or iPhone its full resolution: a Retina display in its shape (3180×2320 on a 12.9" iPad, laid out like 1590×1160), so text is sharp and a normal size.
- The fitted display stands in for the one you're watching: that monitor turns off while you're fitted, and the fitted display takes its place, menu bar and all. Before, the monitor mirrored it, which some monitors can't show (they lost the signal every few seconds and the screens flipped).
- Your other displays stay where they are, and come back exactly as they were when you stop.
- Turning your device resizes the fitted display to match, and windows that don't fit on it any more shrink and move onto it.
- The pointer reaches the very top of the fitted display, so the menu bar can be clicked.
- If Glass quits while fitted, macOS turns the monitor back on.

### Listen addresses

- `--bind` (or `glass config bind`) picks the addresses Glass listens on, for example `--bind tailscale --bind 127.0.0.1` to stay on your tailnet and this computer. `tailscale` means this machine's Tailscale addresses. The default is unchanged: every address. Also in the Mac app's settings. Thanks [@ddedic](https://github.com/ddedic).

## 0.10.0

October 31, 2026

### AI agents read Mac apps as text

- `snapshot` reads a Mac app's window (and its menu bar) as text: each button, field, menu item and line of text, with a ref on everything an agent can act on.
- `press` clicks a button, link, checkbox, tab, menu item or row by ref, through Accessibility. Your pointer doesn't move, even for a window behind others.
- `set_value` fills in a text field by ref without typing, and reports what the field shows afterwards.
- A ref is good only while its window stays the same: if it changed or closed, the action is refused ("Nothing was done") instead of hitting whatever is there now. Replies say whether the action happened, didn't, or was sent but not confirmed.
- The same rules as clicks: an agent's app limits and protected apps apply. Password fields are never read, and agents from other devices can't fill them in.
- Works with native and Electron apps, and with Chrome while its window is visible.

### Lock screen

- Typing the password at the lock screen from a viewer unlocks the Mac. Before, macOS rejected it as incorrect without checking it.
- Keys pressed into a password field aren't shown to viewers or written to the log ("a key, into a password field"). On Linux, the same while the session is locked (logind, hyprlock, swaylock and others).
- Agents with a grant can't type into password fields; they ask you instead.

### Stay awake with the lid closed

- New setting: `glass config lid-awake on`, or **Settings › Stay awake with the lid closed**. A closed laptop stays awake while it's plugged in, so you can still reach and unlock it. On battery it sleeps as usual.
- macOS: asks for the admin password once, to install a rule that allows only `pmset -a disablesleep 0|1`.
- Linux: no password; Glass holds systemd-logind's lid-switch inhibitor.

### Docs

- New section: [A locked screen, or a closed lid](https://glassdesk.dev/docs#a-locked-screen-or-a-closed-lid), and a changelog (this page).

## 0.9.1

October 31, 2026

- Faster Linux encoding: about 2× lower latency on 4K screens (parallel colour conversion, threaded OpenH264), and an optional VA-API hardware encoder.
- Home: pick the Tailscale or the from-anywhere address.
- Guides and comparisons: a redesigned, wider layout.

## 0.9.0

October 30, 2026

- Glass Fleet: every computer on your account in one list (details, actions confirmed with your passkey, and a policy that flags the ones breaking your rules). Off until you turn it on.
- Links reopen on the same device.
- A new home page.

## 0.8.3

October 29, 2026

- `glass status` shows whether the computer is ready to be reached from anywhere.

## 0.8.2

October 28, 2026

- Keyboard and mouse mode on touch screens: the device becomes a trackpad and keyboard while another screen shows the computer.
- Faster builds and CI.

## 0.8.1

October 27, 2026

- Capture restarts when a display wakes, so closing a MacBook's lid no longer freezes the picture.

## 0.8.0

October 26, 2026

- Your computers at glassdesk.dev/computers: passkey accounts (no email, no password) and `glass account add`.

## 0.7.0

October 24, 2026

- Trackpad mode and a compact toolbar on phones.

## 0.6.0

October 24, 2026

- Your device as a second display, Apple Pencil pressure and tilt, Glass Microphone, a file browser, rich clipboard (text, rich text, images), 120 fps and Display P3, and quick support.

## 0.5.0

October 24, 2026

- The Glass app for Mac, notifications on your devices, and Glass as an installable app everywhere.

## 0.4.1

October 23, 2026

- Docs cover display previews, the terminal and the toolbar.

## 0.4.0 and earlier

See [GitHub Releases](https://github.com/Ntarasiuk/glass/releases).
