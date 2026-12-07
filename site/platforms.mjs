// One page per host OS (/mac, /windows, /linux), linked from the home page's "Works with"
// badges. build.mjs fills pages/platform.html with each entry. Facts here must match docs.md.
// A screenshot is shown when public/os/<slug>.webp exists (1600×1000, no personal data).

const MAC_CMD = 'curl -fsSL glassdesk.dev | sh';
const WIN_CMD = 'irm glassdesk.dev | iex';

export const HOST_PAGES = [
  {
    slug: 'mac',
    name: 'macOS',
    title: 'Control your Mac from any browser',
    description: 'Glass is a free, open-source remote desktop for macOS 13+: control your Mac from an iPad, iPhone or any browser with about 20 ms of delay.',
    lead: 'Glass runs on any Mac with macOS 13 Ventura or newer, Apple Silicon or Intel. Control it from an iPad, an iPhone or any laptop browser, with about 20 ms from its screen to yours.',
    shell: 'Terminal',
    prompt: '$',
    command: MAC_CMD,
    commandHint: 'In Terminal on the Mac (Spotlight, ⌘ Space, type Terminal).',
    // [label, release platform, extension, note]: shown only when that file is in the release.
    downloads: [
      ['Glass for Mac (.dmg)', 'darwin-universal', 'dmg', 'Apple Silicon and Intel. Open it and drag Glass to Applications.'],
    ],
    setup: [
      ['Run the installer', 'It checks the checksum, installs to <code>~/.glass</code> and opens <b>Glass.app</b>, which walks through setup in a few clicks.'],
      ['Allow Screen Recording and Accessibility', 'Glass opens each System Settings pane for you and carries on as soon as it works. They stay allowed across updates.'],
      ['Open it from your iPad or phone', 'Scan the QR code, or open the computer from the Machines menu on any of your devices. Tailscale is optional: <code>glass link --anywhere</code> makes a one-time link that works from any network.'],
    ],
    highlights: [
      ['120 fps and Display P3', 'Hardware H.264 or HEVC through VideoToolbox, up to 120 frames a second on a fast display, and wide colour that isn’t clipped to sRGB.'],
      ['Sharp text', 'Native size, HEVC 4:2:2 colour while things move, and a lossless 4:4:4 picture once the screen is still.'],
      ['Your iPad as a second display', 'The desktop extends onto it, Retina where the screen is, like Sidecar with nothing to install.'],
      ['A locked Mac, even with the lid closed', 'Type your password at the lock screen from the viewer. <code>glass config lid-awake on</code> keeps a closed MacBook awake while it’s plugged in.'],
      ['Apple Pencil and your microphone', 'Pressure and tilt reach the Mac as tablet input; your mic comes in as Glass Microphone (<code>glass mic install</code>).'],
      ['Agents and Claude Code', '<code>glass mcp</code> lets an agent read app windows through Accessibility and press buttons without moving your pointer. With Claude Code signed in, chat with it from the viewer.'],
      ['One window', 'Stream a single app’s window instead of the whole display.'],
      ['The Glass app', 'In Applications and the menu bar: who’s connected, links with QR codes, machines, history, agents and settings.'],
    ],
    notes: [
      'Glass runs as your user (a LaunchAgent), never as root. The one exception you can opt into: <b>Stay awake with the lid closed</b> installs a sudoers rule that can only run <code>pmset -a disablesleep 0|1</code>.',
      'FileVault still needs one local login after a restart.',
    ],
    faq: [
      ['Which Macs does it work on?', 'Any Mac with macOS 13 Ventura or newer, Apple Silicon or Intel. One universal build covers both.'],
      ['Why does it ask for Screen Recording and Accessibility?', 'Screen Recording lets Glass see the screen; Accessibility lets it move the pointer and type. Without them you get a black screen, or a picture you can’t control.'],
      ['Can I use ⌘Tab from an iPad?', 'iPadOS keeps ⌘Tab for itself, so Glass sends Ctrl+Tab as ⌘Tab (and Ctrl+Space as ⌘Space), or you can swap ⌘ and ⌥ in iPad Settings.'],
    ],
  },
  {
    slug: 'windows',
    name: 'Windows',
    beta: true,
    title: 'Control your Windows PC from any browser',
    description: 'Glass is a free, open-source remote desktop for Windows 10 and 11 (beta): control your PC from an iPad, phone or any browser, nothing to install on them.',
    lead: 'Glass runs on Windows 10 or 11, x64 or Arm, for your user with no administrator needed. Control it from an iPad, a phone or any browser. Windows support is in beta.',
    shell: 'PowerShell',
    prompt: '>',
    command: WIN_CMD,
    commandHint: 'In PowerShell on the PC (Start menu, type PowerShell).',
    downloads: [
      ['Installer, x64 (.msi)', 'windows-x86_64', 'msi', 'Most PCs: Intel and AMD.'],
      ['Installer, Arm (.msi)', 'windows-arm64', 'msi', 'Snapdragon and other Arm PCs.'],
      ['Portable zip, x64', 'windows-x86_64', 'zip', 'What the PowerShell installer uses.'],
      ['Portable zip, Arm', 'windows-arm64', 'zip', 'What the PowerShell installer uses.'],
    ],
    setup: [
      ['Run the installer', 'It installs to <code>%LOCALAPPDATA%\\Programs\\Glass</code> for your user, starts Glass at sign-in, and runs <code>glass setup</code>. For managed installs there’s a per-machine MSI with Group Policy settings.'],
      ['Allow it on your network', 'Setup adds a firewall rule named Glass for private networks (narrowed to Tailscale’s addresses when you bind Glass to Tailscale).'],
      ['Open it from your iPad or phone', 'Glass appears in the Start menu and the notification area. Open the computer from the Machines menu on your other devices, or make a one-time link with <code>glass link --anywhere</code>.'],
    ],
    highlights: [
      ['Every display', 'DXGI Desktop Duplication captures each display with the pointer drawn in; H.264 is encoded on the GPU through Media Foundation, or with OpenH264.'],
      ['Lock screen, UAC and Ctrl+Alt+Del', '<code>glass service install</code> (one UAC prompt) adds the Glass Secure Desktop service, so you can see and use the lock screen, UAC prompts and elevated windows, and sign in after a restart.'],
      ['Clipboard, sound and files', 'Text, rich text and images both ways, system audio through WASAPI, and file transfer in both directions.'],
      ['Game controllers', 'Controllers on your iPad or laptop reach the PC as an Xbox 360 controller, with the free ViGEmBus driver.'],
      ['A terminal in the viewer', 'PowerShell in the viewer, through ConPTY. Agents get <code>run_command</code> once you turn it on.'],
      ['Agents read windows as text', '<code>glass mcp</code> reads an app’s window through UI Automation and presses buttons or fills fields without moving your pointer.'],
      ['One window', 'Stream a single app’s window instead of the whole display.'],
      ['The Glass app', 'In the Start menu and the tray: setup, who’s connected, links with QR codes, machines, history, agents and settings.'],
    ],
    notes: [
      'Windows builds aren’t code-signed yet (signing through SignPath Foundation is being set up), so SmartScreen may warn before the MSI runs (<b>More info › Run anyway</b>), and Smart App Control may block Glass.',
      'Your microphone reaches the PC through VB-CABLE, if it’s installed.',
      'To remove Glass, uninstall it in <b>Settings › Apps › Installed apps</b>.',
    ],
    faq: [
      ['Does it need administrator rights?', 'No. Glass installs and runs as your user. Only the optional Secure Desktop service (lock screen, UAC, Ctrl+Alt+Del) asks for one UAC prompt.'],
      ['Which versions of Windows?', 'Windows 10 and 11, on x64 or Arm.'],
      ['Can I control the PC after it restarts?', 'Yes, with the Glass Secure Desktop service: it serves the sign-in screen until you sign in, then your own Glass takes over.'],
    ],
  },
  {
    slug: 'linux',
    name: 'Linux',
    beta: true,
    title: 'Control your Linux desktop from any browser',
    description: 'Glass is a free, open-source remote desktop for Linux (beta): Wayland (Hyprland, GNOME, KDE) or X11 (XFCE, i3, xrdp), controlled from any browser.',
    lead: 'Glass runs on Linux x86_64 or ARM64 with glibc 2.39+, on Wayland (built on Hyprland and Omarchy, and works on GNOME and KDE) or X11 (XFCE, i3, xrdp). Control it from an iPad, a phone or any browser. Linux support is in beta.',
    shell: 'a terminal',
    prompt: '$',
    command: MAC_CMD,
    commandHint: 'In a terminal inside your desktop session. Arch, Fedora 40+, Ubuntu 24.04+ and others.',
    downloads: [
      ['Linux x86_64 (.tar.gz)', 'linux-x86_64', 'tar.gz', 'Most PCs. Unpack and run <code>bin/glass setup</code>.'],
      ['Linux ARM64 (.tar.gz)', 'linux-aarch64', 'tar.gz', 'Raspberry Pi 5, Ampere, Apple Silicon VMs. Unpack and run <code>bin/glass setup</code>.'],
    ],
    setup: [
      ['Run the installer', 'It installs to <code>~/.glass</code> and starts <code>glass setup</code>, which installs what’s missing with pacman, apt, dnf or zypper and sets up a systemd user service.'],
      ['Allow screen sharing and input', 'On Wayland, pick the screen in your desktop’s share picker once (Glass remembers it), and setup adds a uinput rule for the mouse and keyboard (<code>sudo</code> once). On X11 there’s nothing to approve.'],
      ['Open it from your iPad or phone', 'Open the computer from the Machines menu on your other devices, or make a one-time link with <code>glass link --anywhere</code>.'],
    ],
    highlights: [
      ['Wayland and X11', 'On Wayland, capture through xdg-desktop-portal and PipeWire on any compositor with a ScreenCast portal. On X11, MIT-SHM capture with XTEST input. Glass picks the right one at run time.'],
      ['Up to 120 fps on the GPU', 'OpenH264 in screen-content mode by default (60 fps), or set <code>GLASS_ENCODER=gpu</code> (or <code>vaapi</code>, <code>nvenc</code>) to encode on the GPU, up to 120 fps.'],
      ['Game controllers', 'Controllers on your iPad or laptop appear as a virtual Xbox 360 controller.'],
      ['Sound and microphone', 'The default output through PipeWire, and your mic as a “Glass microphone” input.'],
      ['Clipboard and files', 'Text and images both ways (wl-clipboard, or xclip on X11), and file transfer in both directions.'],
      ['A closed laptop', '<code>glass config lid-awake on</code> keeps a laptop awake with its lid closed while plugged in, with no password.'],
      ['Agents and Claude Code', '<code>glass mcp</code> gives an agent the screen, pointer and keyboard; with Claude Code signed in, chat with it from the viewer.'],
      ['Sharp text', 'A lossless full-colour picture once the screen is still.'],
    ],
    notes: [
      'Dependencies on Wayland: PipeWire, wl-clipboard and your desktop’s portal (<code>xdg-desktop-portal-hyprland</code>, <code>-gnome</code>, <code>-kde</code> or <code>-wlr</code>). On X11: PipeWire and xclip.',
      'On X11 the service needs the session’s <code>DISPLAY</code> and <code>XAUTHORITY</code>, so run <code>glass setup</code> inside the desktop session.',
      'Keys arrive as typed: ⌘ on an Apple keyboard is Super. Hyprland keeps its own Super shortcuts.',
    ],
    faq: [
      ['Which desktops does it work on?', 'Wayland compositors with a ScreenCast portal (Hyprland, GNOME, KDE, wlroots compositors such as Sway) and X11 sessions (XFCE, i3, xrdp).'],
      ['Does it run as root?', 'No. It’s a systemd user service. Setup asks for <code>sudo</code> only to install packages and the uinput rule on Wayland.'],
      ['Can I view from Linux too?', 'Yes. Open the Glass URL in Chrome, Chromium or Firefox: with a Mac on the other end, PC keyboard mode maps Ctrl to ⌘.'],
    ],
  },
];
