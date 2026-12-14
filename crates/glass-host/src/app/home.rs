//! Home: is Glass ready, a way to connect your own device (with a QR code), anything that
//! needs you, the privacy screen while someone's connected, and your other computers (add
//! this one to your account, set up another, connect to one, invite someone, get help).

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::data::Tailnet;
use super::ui::{self, I};
use super::{GlassApp, Page, Store, act, actions};
use crate::permissions;

impl GlassApp {
    pub(super) fn home(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let snap = store.snap.clone();
        let tailnet = store.tailnet.clone();
        let loaded = store.loaded;
        let others = store.machines.iter().filter(|m| !m.is_self).count();
        let nearby = store.nearby_only();
        let on_account = store.on_account();
        let theme = cx.theme().clone();
        let (screen, input) = snap.permissions();
        // Your own devices: Tailscale's address when this computer has one, else a link that
        // works from any network, made when asked for.
        let tailnet_url = snap.url().filter(|u| u.starts_with("https://"));
        let on_tailnet = tailnet_url.is_some();
        let device_link = self.device_link.clone();
        let link_busy = self.device_link_busy;
        let qr = tailnet_url.clone().or_else(|| device_link.as_ref().map(|(u, _)| u.clone()));

        let (title, line, tint) = if !loaded {
            ("Checking…", String::new(), theme.muted_foreground)
        } else if !snap.running() {
            (
                "Glass is off",
                if snap.installed { "The background service isn't running." } else { "Turn it on to connect from your other devices." }.to_string(),
                theme.danger,
            )
        } else if !screen {
            ("Glass can't see this screen yet", "Allow it below, then you're set.".to_string(), theme.warning)
        } else if !snap.viewers.is_empty() {
            (
                "In use",
                match snap.viewers.len() {
                    1 => format!("{} is connected.", snap.viewers[0].describe),
                    n => format!("{n} devices are connected."),
                },
                theme.primary,
            )
        } else if device_link.is_some() {
            ("Scan with your iPad or phone", "Point its camera at the code, or send it the link.".to_string(), theme.success)
        } else if on_tailnet {
            ("Ready for connections", "Scan the code, or open the address on any device signed in to your Tailscale.".to_string(), theme.success)
        } else {
            ("Ready for connections", "Connect your iPad, phone or a laptop: it opens in the browser, nothing to install.".to_string(), theme.success)
        };

        let mono_box = |text: String| ui::mono(text).px_2p5().py_1p5().rounded(px(7.)).bg(theme.background).border_1().border_color(theme.border).truncate();
        // The hero: status, then a way in for your own device, with a QR code to scan.
        let hero = h_flex()
            .p_5()
            .gap_6()
            .rounded(px(16.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .child(ui::status(
                        match () {
                            _ if !loaded => "Checking",
                            _ if !snap.running() => "Off",
                            _ if !snap.viewers.is_empty() => "Live",
                            _ => "On",
                        },
                        tint,
                    ))
                    .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(line))
                    .when(snap.running(), |d| match (&tailnet_url, &device_link) {
                        (_, Some((url, summary))) => {
                            let copy = url.clone();
                            d.child(div().text_xs().text_color(theme.muted_foreground).child(summary.clone())).child(
                                h_flex()
                                    .gap_2()
                                    .child(mono_box(url.clone()))
                                    .child(ui::icon_button("copy-device-link", I::Copy, "Copy the link").on_click(move |_, window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                                        super::toast(window, cx, Ok("Link copied.".into()));
                                    }))
                                    .child(Button::new("done-device-link").ghost().small().label("Done").on_click(cx.listener(|this, _, _, cx| {
                                        this.device_link = None;
                                        cx.notify();
                                    }))),
                            )
                        }
                        (Some(url), None) => {
                            let copy = url.clone();
                            let open = url.clone();
                            d.child(
                                h_flex()
                                    .gap_2()
                                    .child(mono_box(url.clone()))
                                    .child(ui::icon_button("copy-url", I::Copy, "Copy the address").on_click(move |_, window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                                        super::toast(window, cx, Ok("Address copied.".into()));
                                    }))
                                    .child(ui::icon_button("open-url", I::ExternalLink, "Open in your browser").on_click(move |_, _, _| actions::open(&open))),
                            )
                        }
                        (None, None) => d.child(
                            h_flex().mt_1().child(
                                Button::new("connect-device")
                                    .primary()
                                    .icon(I::QrCode)
                                    .label("Connect a device")
                                    .loading(link_busy)
                                    .disabled(link_busy || !snap.policy.allows("links"))
                                    .on_click(cx.listener(|this, _, window, cx| this.make_device_link(window, cx))),
                            ),
                        ),
                    })
                    // Another computer on this network needs no link: its Glass app finds this one.
                    .when_some(snap.lan.clone().filter(|_| snap.running() && !on_tailnet && device_link.is_none()), |d, lan| {
                        d.child(div().text_xs().text_color(theme.muted_foreground).child(format!(
                            "Another computer on this network? Its Glass app lists this one under Machines ({lan})."
                        )))
                    })
                    .when(loaded && !snap.running(), |d| {
                        let installed = snap.installed;
                        d.child(
                            h_flex().mt_1().child(Button::new("turn-on").primary().icon(I::Power).label("Turn on Glass").on_click(
                                move |_, window, cx| {
                                    act(window, cx, move || if installed { actions::restart() } else { actions::install(true) })
                                },
                            )),
                        )
                    }),
            )
            .when_some(qr.filter(|_| snap.running() && screen), |d, url| {
                d.child(
                    v_flex()
                        .items_center()
                        .gap_2()
                        .child(ui::qr(&url, 132.))
                        .child(div().text_xs().text_color(theme.muted_foreground).child("Scan with your iPad")),
                )
            });

        // What still needs doing.
        let mut fixes = Vec::new();
        if loaded && snap.running() {
            if !screen {
                fixes.push(ui::icon_row(
                    I::Monitor,
                    theme.warning,
                    "Allow Screen Recording",
                    "So Glass can show this screen. macOS may ask to quit and reopen Glass; that's fine.",
                    h_flex()
                        .gap_2()
                        .child(Button::new("fix-screen").primary().small().label("Allow…").on_click(|_, _, _| {
                            permissions::open_pane(permissions::SCREEN_RECORDING_PANE)
                        }))
                        .child(Button::new("restart-screen").ghost().small().label("Restart Glass").on_click(|_, window, cx| {
                            act(window, cx, actions::restart)
                        })),
                    cx,
                ));
            }
            if !input {
                fixes.push(ui::icon_row(
                    I::MousePointerClick,
                    theme.warning,
                    "Allow Accessibility",
                    "So your devices can use this computer's mouse and keyboard.",
                    Button::new("fix-input")
                        .primary()
                        .small()
                        .label("Allow…")
                        .on_click(|_, _, _| permissions::open_pane(permissions::ACCESSIBILITY_PANE)),
                    cx,
                ));
            }
        }
        // Tailscale is optional: only worth fixing when this computer was reached through it.
        match &tailnet {
            _ if !on_tailnet => {}
            Tailnet::Missing | Tailnet::NotRunning | Tailnet::LoggedOut => fixes.push(ui::icon_row(
                I::Network,
                theme.warning,
                if tailnet == Tailnet::LoggedOut { "Tailscale is signed out" } else { "Tailscale isn't running" },
                "Your devices reach this computer through it. Open Tailscale and sign in.",
                Button::new("open-ts").small().label("Open Tailscale").on_click(|_, _, _| actions::open_tailscale()),
                cx,
            )),
            Tailnet::NoHttps(_) => fixes.push(ui::icon_row(
                I::Lock,
                theme.warning,
                "Turn on HTTPS for your tailnet",
                "Browsers need it for Glass. One switch at the bottom of Tailscale's DNS page.",
                Button::new("https").small().label("Open DNS settings").on_click(|_, _, _| actions::open("https://login.tailscale.com/admin/dns")),
                cx,
            )),
            _ => {}
        }
        for ask in snap.agent.asks.iter().take(1) {
            fixes.insert(
                0,
                ui::icon_row(
                    I::Bot,
                    theme.primary,
                    if ask.consent {
                        "An agent asks to use this computer"
                    } else if ask.help {
                        "An agent needs your help"
                    } else {
                        "An agent asks before it acts"
                    },
                    // A consent's request id isn't for people.
                    ask.text.rsplit_once(" [").filter(|_| ask.consent).map_or(ask.text.clone(), |(t, _)| t.to_string()),
                    Button::new("see-ask").primary().small().label("Answer").on_click(cx.listener(|this, _, _, cx| this.go(Page::Agents, cx))),
                    cx,
                ),
            );
        }
        for p in snap.pending.iter().take(3) {
            let id = p.id;
            fixes.insert(
                0,
                ui::icon_row(
                    I::Hand,
                    theme.primary,
                    "Wants to connect",
                    p.who.clone(),
                    h_flex()
                        .gap_2()
                        .child(Button::new(("deny", id)).ghost().small().label("Deny").on_click(move |_, window, cx| {
                            act(window, cx, move || actions::decide(id, false))
                        }))
                        .child(Button::new(("watch", id)).ghost().small().label("View only").on_click(move |_, window, cx| {
                            act(window, cx, move || actions::decide_as(id, true, true))
                        }))
                        .child(Button::new(("allow", id)).primary().small().label("Allow").on_click(move |_, window, cx| {
                            act(window, cx, move || actions::decide(id, true))
                        })),
                    cx,
                ),
            );
        }

        // While someone's connected: blank this screen right now (Settings has the default).
        let live: Vec<AnyElement> = if snap.viewers.is_empty() {
            Vec::new()
        } else {
            vec![ui::icon_row(
                I::EyeOff,
                theme.primary,
                "Privacy screen",
                ui::managed("Blank this screen and block its keyboard and mouse until everyone leaves.", snap.policy.locked("privacy")),
                Switch::new("privacy").accessibility_label("Privacy screen").checked(snap.privacy).disabled(snap.policy.locked("privacy")).on_click(|on: &bool, window, cx| {
                    let on = *on;
                    act(window, cx, move || actions::privacy(on))
                }),
                cx,
            )]
        };

        // Your computers: this one on your account, a new one set up, another one opened.
        let remote_locked = snap.policy.locked("remote") && !snap.remote;
        // (Details are kept to what fits on a row's one line.)
        // Your account lives in Settings; Home only offers to add this computer until it's on it.
        let mut computers = Vec::new();
        if on_account != Some(true) {
            computers.push(ui::icon_row(
                I::KeyRound,
                theme.primary,
                "Open this computer from anywhere",
                ui::managed("Add it to your glassdesk.dev account; your passkey then opens it from your other devices.", remote_locked),
                Button::new("account-add").small().label("Add to my account").disabled(remote_locked).on_click(|_, window, cx| act(window, cx, actions::account_add)),
                cx,
            ));
        }
        computers.push(ui::icon_row(
            I::Download,
            theme.primary,
            "Set up another computer",
            if cfg!(windows) { "Run this in its PowerShell; for a Mac or Linux see glassdesk.dev." } else { "Run this in its Terminal; for Windows see glassdesk.dev." },
            h_flex()
                .gap_1()
                .child(ui::mono(INSTALL).px_2().py_1().rounded(px(6.)).bg(theme.background).border_1().border_color(theme.border))
                .child(ui::icon_button("copy-install", I::Copy, "Copy the command").on_click(|_, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(INSTALL.into()));
                    super::toast(window, cx, Ok("Copied. Paste it into the other computer's terminal.".into()));
                })),
            cx,
        ));
        // The ones heard on this network, to open right here.
        let more_nearby = nearby.len().saturating_sub(NEARBY_SHOWN);
        computers.extend(self.nearby_rows(&nearby[..nearby.len().min(NEARBY_SHOWN)], cx));
        computers.push(ui::icon_row(
            I::Monitor,
            theme.primary,
            "Connect to another computer",
            match (others, more_nearby) {
                (0, 0) => "Your computers on this network, over your VPN or on Tailscale, or a link someone sent you.".to_string(),
                (n, 0) => format!("{n} on your tailnet, or a link someone sent you."),
                (0, m) => format!("{m} more on this network, or a link someone sent you."),
                (n, m) => format!("{n} on your tailnet, {m} more on this network, or a link someone sent you."),
            },
            Button::new("home-machines").small().label("Machines").on_click(cx.listener(|this, _, _, cx| this.go(Page::Machines, cx))),
            cx,
        ));
        computers.push(ui::icon_row(
            I::Link,
            theme.primary,
            "Invite someone",
            "A link for one person, for as long as you choose. Cut them off any time.",
            Button::new("make-link").small().label("Invite…").on_click(cx.listener(|this, _, _, cx| this.go(Page::Links, cx))),
            cx,
        ));
        computers.push(ui::icon_row(
            I::Hand,
            theme.primary,
            "Get help with this computer",
            "Show a short code to someone you trust, and they can see and fix things.",
            Button::new("get-help").small().label("Get help").on_click(|_, window, cx| act(window, cx, actions::get_help)),
            cx,
        ));
        let recent: Vec<AnyElement> = snap.log.iter().take(4).map(|e| super::history::entry_row(e, cx)).collect();

        ui::page("Home", machine_line(), cx)
            .child(hero)
            .when(!fixes.is_empty(), |d| d.child(ui::section("Needs you", fixes, cx)))
            .when(!live.is_empty(), |d| d.child(ui::section("Right now", live, cx)))
            .child(ui::section("Your computers", computers, cx))
            .when(!recent.is_empty(), |d| d.child(ui::section("Recent", recent, cx)))
    }
}

impl GlassApp {
    /// Home's "Connect a device": a link for one of your own devices, from any network, that
    /// keeps it connected for a week (as setup's does).
    fn make_device_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.device_link_busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async { actions::link(super::setup::SETUP_GRANT, true, crate::access::Scope::default()) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.device_link_busy = false;
                match r {
                    Ok(made) => this.device_link = Some(made),
                    Err(e) => super::toast(window, cx, Err(e)),
                }
                Store::refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

/// What sets Glass up on another computer (the same one-liner as the website's).
const INSTALL: &str = if cfg!(windows) { "irm glassdesk.dev/install.ps1 | iex" } else { "curl -fsSL glassdesk.dev | sh" };
/// How many computers heard on this network Home lists itself; the rest are on Machines.
const NEARBY_SHOWN: usize = 3;

/// "Studio Mac · macOS 15.4", read once.
fn machine_line() -> &'static str {
    static LINE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LINE.get_or_init(|| format!("{} · {}", hostname(), crate::platform::os_version()))
}

pub fn hostname() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        std::process::Command::new("scutil")
            .args(["--get", "ComputerName"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "This computer".into())
    })
}
