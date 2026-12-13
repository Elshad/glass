//! Settings: what most people change, in plain words, on one short page: Glass on or off,
//! asking before connecting, Tailscale, your account, what happens while someone's connected,
//! notifications and the look. Troubleshooting (restart, setup, logs, feedback) and Advanced
//! (reaching this computer, signing in and the access token, video, your own network) open when asked for.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::data::Tailnet;
use super::ui::{self, I};
use super::{GlassApp, Page, Store, act, actions};
use crate::settings;

/// Settings typed in, by key. Secrets are masked and never shown back.
const TEXT: &[&str] = &[
    "recordings-dir",
    "relay",
    "forward-ports",
    "bind",
    "name",
    "accent",
    "oidc-issuer",
    "oidc-client-id",
    "oidc-client-secret",
    "oidc-allow",
    "ldap-url",
    "ldap-user-dn",
    "ldap-base-dn",
    "ldap-user-filter",
    "ldap-bind-dn",
    "ldap-bind-password",
    "ldap-group-attr",
    "posture-tailnet-tags",
    "posture-os",
    "posture-min-browser",
];

pub fn secret(key: &str) -> bool {
    matches!(key, "oidc-client-secret" | "ldap-bind-password")
}

/// `glass config`'s help line, as a placeholder.
fn help(key: &str) -> &'static str {
    settings::KEYS.iter().find(|(k, _)| *k == key).map_or("", |(_, h)| h)
}

impl GlassApp {
    pub(super) fn make_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = settings::load();
        for &key in TEXT {
            let value = if secret(key) { String::new() } else { current.get(key).unwrap_or_default() };
            let placeholder = if secret(key) { "Not set".to_string() } else { format!("e.g. {}", example(key)) };
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).masked(secret(key)).default_value(value));
            self._subs.push(cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit(key, state.clone(), window, cx);
                }
            }));
            self.fields.insert(key, state);
        }
    }

    /// Saves a typed setting when it changed.
    fn commit(&mut self, key: &'static str, state: Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        let value = state.read(cx).value().trim().to_string();
        if secret(key) {
            if value.is_empty() {
                return;
            }
            state.update(cx, |s, cx| s.set_value("", window, cx));
        } else if settings::load().get(key).unwrap_or_default() == value {
            return;
        }
        cx.spawn_in(window, async move |_, cx| {
            let r = cx.background_executor().spawn({
                let value = value.clone();
                async move { actions::set_setting(key, &value) }
            }).await;
            let _ = cx.update(|window, cx| {
                match r {
                    Ok(_) => {
                        // Show it as stored (normalized, e.g. lowercased).
                        if !secret(key) {
                            let stored = settings::load().get(key).unwrap_or_default();
                            state.update(cx, |s, cx| s.set_value(stored, window, cx));
                        }
                        super::toast(window, cx, Ok("Saved.".into()));
                    }
                    Err(e) => super::toast(window, cx, Err(e)),
                }
                Store::refresh(cx);
            });
        })
        .detach();
    }

    /// A text setting's row.
    pub(super) fn field(&self, key: &'static str, title: &str, detail: &str, cx: &App) -> AnyElement {
        let locked = self.store.read(cx).snap.policy.locked(key);
        let input = Input::new(&self.fields[key]).small().w(super::text_size::pt(250.)).disabled(locked).when(secret(key), |i| i.mask_toggle());
        ui::row(title.to_string(), ui::managed(detail, locked), input, cx)
    }

    /// An on/off setting's row.
    pub(super) fn toggle(&self, key: &'static str, title: &str, detail: &str, on: bool, cx: &App) -> AnyElement {
        let locked = self.store.read(cx).snap.policy.locked(key);
        ui::row(
            title.to_string(),
            ui::managed(detail, locked),
            Switch::new(key).accessibility_label(title.to_string()).checked(on).disabled(locked).on_click(move |on: &bool, window, cx| {
                let v = if *on { "on" } else { "off" };
                act(window, cx, move || actions::set_setting(key, v))
            }),
            cx,
        )
    }

    pub(super) fn settings(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let snap = store.snap.clone();
        let update = store.update_available().map(str::to_string);
        let signed_in = store.account.is_some();
        let on_account = store.on_account();
        let tailnet = store.tailnet.clone();
        let loaded = store.loaded;
        let theme = cx.theme().clone();
        let s = &snap.settings;
        let on_tailnet = snap.url().is_some_and(|u| u.starts_with("https://"));

        // ---- The basics ----

        // One switch for Glass itself: on is running and starting at login; off is neither.
        let running = snap.running();
        let installed = snap.installed;
        let master = ui::row(
            "Glass is on",
            if !loaded {
                "Checking…".to_string()
            } else if running {
                "Your devices can connect. It starts when you log in.".to_string()
            } else if installed {
                "It's set to start, but isn't running. Switch it on to start it now.".to_string()
            } else {
                "Nobody can connect while it's off.".to_string()
            },
            Switch::new("glass-on").accessibility_label("Glass is on").checked(running).disabled(!loaded).on_click(move |on: &bool, window, cx| {
                if *on {
                    act(window, cx, move || if installed { actions::restart() } else { actions::install(true) })
                } else {
                    confirm(window, cx, "Turn off Glass?", "Nobody can connect until you turn it on again. Your settings stay.", "Turn off", actions::uninstall)
                }
            }),
            cx,
        );

        // Ask before connecting: never, for guests (people with a link), or for everyone.
        let ask = if s.ask_everyone { 2 } else { usize::from(s.ask_guests) };
        let ask_locked = snap.policy.locked("ask-guests") || snap.policy.locked("ask-everyone");
        let ask_row = ui::row(
            "Ask before connecting",
            ui::managed(
                match ask {
                    0 => "Anyone with access connects straight away.",
                    1 => "Someone with a link waits until you allow them. Your own devices don't.",
                    _ => "Every connection waits until you allow it, your own devices too.",
                },
                ask_locked,
            ),
            ui::segmented(
                "ask",
                "Ask before connecting",
                &["Never", "Guests", "Everyone"],
                ask,
                ask_locked,
                move |i, window, cx| {
                    let (guests, everyone) = match i {
                        0 => ("off", "off"),
                        1 => ("on", "off"),
                        _ => ("on", "on"),
                    };
                    act(window, cx, move || {
                        actions::set_setting("ask-guests", guests)?;
                        actions::set_setting("ask-everyone", everyone)
                    })
                },
                cx,
            ),
            cx,
        );

        // Your glassdesk.dev account: where it stands, and the one or two things to do.
        let account = ui::row(
            "Your account",
            match (signed_in, on_account) {
                (false, _) => "Sign in with a passkey at glassdesk.dev to list your computers and open them from anywhere.".to_string(),
                (true, Some(true)) => "Signed in. This computer is on your account.".to_string(),
                (true, _) => "Signed in. Add this computer to open it from your other devices.".to_string(),
            },
            h_flex()
                .gap_2()
                .when(signed_in, |d| d.child(Button::new("account-out-s").small().ghost().label("Sign out").on_click(|_, window, cx| Store::account_sign_out(window, cx))))
                .child(if on_account == Some(true) {
                    Button::new("account-remove-s").small().ghost().label("Remove…").on_click(|_, window, cx| {
                        confirm(window, cx, "Take this computer off your account?", "It stops showing at glassdesk.dev/computers, and the account can no longer manage it. Add it again any time.", "Remove", actions::account_remove)
                    })
                } else if signed_in {
                    Button::new("account-add-s").small().label("Add this computer").on_click(|_, window, cx| act(window, cx, actions::account_add))
                } else {
                    Button::new("account-in-s").small().label("Sign in").on_click(|_, window, cx| Store::account_sign_in(window, cx))
                }),
            cx,
        );

        let basics = vec![master, ask_row, tailscale_row(&tailnet, on_tailnet, cx), account];

        // What this computer does while someone is connected.
        let lid_detail = if cfg!(windows) {
            "While plugged in, closing the lid does nothing, so you can keep using it from a viewer."
        } else {
            "While on power, so you can still unlock it from a viewer. Asks for your password once."
        };
        let connected = vec![
            self.toggle("privacy", "Privacy screen", "Blank this screen and block its keyboard and mouse while someone's connected.", s.privacy, cx),
            self.toggle("lid-awake", "Stay awake with the lid closed", lid_detail, s.lid_awake, cx),
            self.toggle(
                "keep-screens-on",
                "Keep screens on",
                "Even when nobody's connected. Off: the screens sleep as usual, and stay on only while someone's viewing.",
                s.keep_screens_on,
                cx,
            ),
            ui::row(
                "Microphone from your devices",
                match &snap.mic {
                    Some(name) if cfg!(windows) => format!("Ready: a viewer's mic plays into {name}; pick it as the microphone in your apps."),
                    Some(name) => format!("Ready: a viewer's mic plays into {name}, the Mac's default input while it's on."),
                    None if cfg!(windows) => "Talk into this computer's apps from your iPad or phone. Needs VB-CABLE, a free virtual audio cable.".into(),
                    None => "Talk into this Mac's apps from your iPad or phone. Needs a small audio driver; asks for your password once.".into(),
                },
                match &snap.mic {
                    Some(_) => ui::status("Ready", theme.success).into_any_element(),
                    None => Button::new("install-mic")
                        .small()
                        .icon(I::Download)
                        .label("Install…")
                        .on_click(|_, window, cx| act(window, cx, || crate::mic::install(crate::mic::Ask::Dialog)))
                        .into_any_element(),
                },
                cx,
            ),
        ];

        let mut notify: Vec<AnyElement> = snap
            .notify
            .iter()
            .map(|d| {
                let (test, off) = (d.id.clone(), d.id.clone());
                ui::icon_row(
                    I::Smartphone,
                    theme.primary,
                    d.device.clone(),
                    d.what.clone(),
                    h_flex()
                        .gap_2()
                        .child(Button::new(SharedString::from(format!("test-{}", d.id))).small().ghost().label("Test").accessibility_label(format!("Send a test to {}", d.device)).on_click(move |_, window, cx| {
                            let id = test.clone();
                            act(window, cx, move || crate::push::test(Some(&id)).map(|n| if n > 0 { "Sent. Check that device.".into() } else { "That device didn't take it.".into() }))
                        }))
                        .child(ui::icon_button(SharedString::from(format!("off-{}", d.id)), I::Trash, format!("Stop notifying {}", d.device)).on_click(move |_, window, cx| {
                            let id = off.clone();
                            act(window, cx, move || crate::push::remove(&id).map(|_| "Notifications off for that device.".into()))
                        })),
                    cx,
                )
            })
            .collect();
        if notify.is_empty() {
            notify.push(ui::note("None yet. On your phone or iPad, open Glass and tap the bell in its toolbar.", cx));
        }

        let appearance = vec![
            ui::row("Text size", "Everything in this window grows with it.", text_sizes(cx), cx),
            self.field("name", "Name in the viewer", "Instead of this computer's name.", cx),
            ui::row("Colour", ui::managed("The highlight in the viewer.", snap.policy.locked("accent")), swatches(s.accent.as_deref(), snap.policy.locked("accent"), cx), cx),
        ];

        // ---- Troubleshooting, when opened ----
        let troubleshoot = vec![
            ui::row(
                format!("Glass {}", crate::update::CURRENT),
                match (&update, crate::update::blocked()) {
                    (_, Some(why)) => why.into(),
                    (Some(v), None) => format!("Version {v} is available: update from the bottom of the sidebar."),
                    (None, None) => "You're up to date.".into(),
                },
                Button::new("docs").small().ghost().label("Help pages").icon(I::ExternalLink).on_click(|_, _, _| actions::open("https://glassdesk.dev/docs")),
                cx,
            ),
            ui::row(
                "Restart Glass",
                "Fixes most problems. Anyone connected reconnects by themselves.",
                Button::new("restart").small().icon(I::RotateCw).label("Restart").disabled(!installed).on_click(|_, window, cx| act(window, cx, actions::restart)),
                cx,
            ),
            ui::row(
                "Set up again",
                "Turn on, permissions and connecting your iPad, step by step.",
                Button::new("setup-again").small().label("Start").on_click(cx.listener(|this, _, _, cx| {
                    this.setup = Some(super::setup::Setup::default());
                    cx.notify();
                })),
                cx,
            ),
            ui::row(
                "Logs",
                "What Glass did, to send along with a problem.",
                Button::new("logs").small().ghost().icon(I::FileText).label("Open").on_click(|_, _, _| actions::open(&crate::platform::log_dir().display().to_string())),
                cx,
            ),
            v_flex()
                .px_4()
                .py_3()
                .gap_2()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Send feedback"))
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.feedback).small()))
                        .child(Button::new("send-feedback").small().icon(I::Send).label("Send").on_click(cx.listener(|this, _, window, cx| {
                            let t = this.feedback.read(cx).value().to_string();
                            this.feedback.update(cx, |s, cx| s.set_value("", window, cx));
                            act(window, cx, move || actions::feedback(&t));
                        }))),
                )
                .into_any_element(),
        ];

        // ---- Advanced, when opened ----
        // Grouped by what it's for, each row only where it applies, one line of plain words.

        // How this computer is reached.
        let mut reach = vec![
            ui::row(
                "Reach from anywhere",
                ui::managed("Links work from any network, end-to-end encrypted. Off: only this network and your tailnet.", snap.policy.locked("remote")),
                Switch::new("remote-s").accessibility_label("Reach from anywhere").checked(snap.remote).disabled(snap.policy.locked("remote")).on_click(|on: &bool, window, cx| {
                    let on = *on;
                    act(window, cx, move || actions::set_remote(on))
                }),
                cx,
            ),
            self.toggle("nearby", "Show up on this network", "Glass on other computers here lists this one. They still need your OK to connect.", !s.nearby_off, cx),
        ];
        // Only means something on a tailnet (or once it's been turned on).
        if on_tailnet || s.tailnet_members {
            reach.push(self.toggle("tailnet-members", "Let everyone on my tailnet in", "As guests, without the token. Off: only your own devices.", s.tailnet_members, cx));
        }

        // How people prove who they are.
        let token = snap.token.clone();
        let shown = if self.show_token { token.clone() } else { "•".repeat(token.len().clamp(8, 24)) };
        let mut sign_in = Vec::new();
        // Only once this computer is on your account (or it's been turned off).
        if on_account == Some(true) || s.account_open_off {
            sign_in.push(self.toggle("account-open", "My passkey opens this computer", "From the Glass app on your other devices. Off: it asks for the access token.", !s.account_open_off, cx));
        }
        sign_in.push(ui::row(
            "Access token",
            "A password for devices that aren't yours or on your tailnet.",
            h_flex()
                .gap_1()
                .child(ui::mono(shown).px_2().py_1().rounded(px(6.)).bg(theme.background).border_1().border_color(theme.border))
                .child(ui::icon_button("show-token", if self.show_token { I::EyeOff } else { I::Eye }, if self.show_token { "Hide the token" } else { "Show the token" }).on_click(cx.listener(|this, _, _, cx| {
                    this.show_token = !this.show_token;
                    cx.notify();
                })))
                .child(ui::icon_button("copy-token", I::Copy, "Copy the token").on_click(move |_, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(token.clone()));
                    super::toast(window, cx, Ok("Token copied.".into()));
                }))
                .child(Button::new("change-token").small().ghost().label(if self.token_change { "Done" } else { "Change…" }).accessibility_label(if self.token_change { "Done changing the token" } else { "Change the token" }).on_click(cx.listener(|this, _, _, cx| {
                    this.token_change = !this.token_change;
                    cx.notify();
                }))),
            cx,
        ));
        if self.token_change {
            // One row: type your own and Set, or let Glass make a random one.
            sign_in.push(ui::row(
                "New token",
                "Type one (16+ characters), or make a random one. Devices using the old one sign in again.",
                h_flex()
                    .gap_2()
                    .child(Input::new(&self.token_input).small().w(super::text_size::pt(180.)).mask_toggle())
                    .child(Button::new("set-token").small().label("Set").on_click(cx.listener(|this, _, window, cx| {
                        let t = this.token_input.read(cx).value().to_string();
                        this.token_input.update(cx, |s, cx| s.set_value("", window, cx));
                        act(window, cx, move || actions::set_token(&t));
                    })))
                    .child(Button::new("reset-token").small().danger().label("Random…").on_click(|_, window, cx| {
                        confirm(window, cx, "Make a new access token?", "Devices that signed in with the old token must sign in again.", "Make new token", actions::reset_token)
                    })),
                cx,
            ));
        }
        sign_in.push(ui::row(
            "Teams and single sign-on",
            "Company sign-in (Google, Okta, Entra, LDAP), access rules and device checks.",
            Button::new("open-teams").small().label("Open").icon(I::ChevronRight).on_click(cx.listener(|this, _, _, cx| this.go(Page::Teams, cx))),
            cx,
        ));

        // Video: sharper picture, and recording with where it goes, in one row.
        let rec_dir = settings::recordings_dir(s);
        let record_locked = snap.policy.locked("record");
        let media = vec![
            self.toggle("hevc", "Sharper video (HEVC)", "Same bandwidth, more detail, when every device watching supports it.", s.hevc, cx),
            ui::row(
                "Record every session",
                ui::managed(format!("Saved as videos in {}.", rec_dir.display()), record_locked),
                h_flex()
                    .gap_1()
                    .child(Button::new("choose-rec").small().ghost().label("Change…").accessibility_label("Change the recordings folder").on_click(cx.listener(|_, _, window, cx| {
                        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
                        cx.spawn_in(window, async move |_, cx| {
                            if let Ok(Ok(Some(paths))) = paths.await
                                && let Some(dir) = paths.first()
                            {
                                let dir = dir.display().to_string();
                                let _ = cx.update(|window, cx| act(window, cx, move || actions::set_setting("recordings-dir", &dir)));
                            }
                        })
                        .detach();
                    })))
                    .child(ui::icon_button("open-rec", I::Folder, "Show recordings").on_click(move |_, _, _| {
                        let _ = std::fs::create_dir_all(&rec_dir);
                        actions::open(&rec_dir.display().to_string())
                    }))
                    .child(Switch::new("record").accessibility_label("Record every session").checked(s.record).disabled(record_locked).on_click(|on: &bool, window, cx| {
                        let v = if *on { "on" } else { "off" };
                        act(window, cx, move || actions::set_setting("record", v))
                    })),
                cx,
            ),
        ];

        // For people who run their own network: typed, saved on Return or leaving the field.
        let network = vec![
            self.field("forward-ports", "Web apps on this computer", "Ports your devices may open through Glass, like 3000.", cx),
            self.field("relay", "Your own relay", "A server you run, instead of glassdesk.dev, for reaching from anywhere.", cx),
            self.field("bind", "Listen on", "Blank: everywhere. tailscale: only your tailnet. Or addresses. Restart to apply.", cx),
        ];

        let (trouble, advanced) = (self.show_troubleshoot, self.show_advanced);
        let disclosure = |id: &'static str, label: &'static str, open: bool, flip: fn(&mut GlassApp), cx: &mut Context<Self>| {
            ui::disclosure(id, label, open).on_click(cx.listener(move |this, _, _, cx| {
                flip(this);
                cx.notify();
            }))
        };
        ui::page("Settings", "Who can connect, what happens while they are, and how Glass looks.", cx)
            .child(ui::section("", basics, cx))
            .child(ui::section("While someone's connected", connected, cx))
            .child(ui::section("Notifications on your devices", notify, cx))
            .child(ui::section("Appearance", appearance, cx))
            .child(
                h_flex()
                    .justify_center()
                    .gap_2()
                    .child(disclosure("troubleshoot", "Troubleshooting", trouble, |this| this.show_troubleshoot = !this.show_troubleshoot, cx))
                    .child(disclosure("advanced", "Advanced", advanced, |this| this.show_advanced = !this.show_advanced, cx)),
            )
            .when(trouble, |d| d.child(ui::section("Troubleshooting", troubleshoot, cx)))
            .when(advanced, |d| {
                d.child(ui::section("Reaching this computer", reach, cx))
                    .child(ui::section("Signing in", sign_in, cx))
                    .child(ui::section("Video", media, cx))
                    .child(ui::section("Your own network", network, cx))
            })
    }
}

/// The text size, as a row of A's from small to large (⌘+ and ⌘− step through the rest).
fn text_sizes(cx: &App) -> impl IntoElement {
    const SIZES: [(f32, &str); 5] = [(12., "Small"), (14., "Default"), (16., "Large"), (18., "Larger"), (20., "Largest")];
    let now = super::text_size::get();
    ui::pill(cx).children(SIZES.iter().enumerate().map(|(i, &(size, name))| {
        ui::choice_with(("text-size", i), format!("{name} text"), now == size, cx)
            .w(super::text_size::pt(30.))
            .tooltip(name)
            // Each A at the size it stands for, relative to the window's.
            .child(div().text_size(rems(0.62 + 0.11 * i as f32)).font_weight(FontWeight::MEDIUM).child("A"))
            .on_click(move |_, _, cx| super::text_size::set(size, cx))
    }))
}

/// The viewer's highlight: a few colours to pick from (the first is Glass's own).
fn swatches(accent: Option<&str>, locked: bool, cx: &App) -> impl IntoElement {
    const COLOURS: [(u32, &str); 6] = [(0x5cb2ff, "Blue"), (0xa78bfa, "Purple"), (0xf472b6, "Pink"), (0xfb923c, "Orange"), (0xfacc15, "Yellow"), (0x4ade80, "Green")];
    let theme = cx.theme();
    let current = accent.map(|a| a.trim_start_matches('#').to_lowercase());
    h_flex().gap_1().children(COLOURS.iter().enumerate().map(|(i, &(hex, name))| {
        let code = format!("{hex:06x}");
        let on = match &current {
            None => i == 0,
            Some(c) => *c == code,
        };
        Button::new(("swatch", i))
            .ghost()
            .small()
            .rounded(px(99.))
            .size(super::text_size::pt(28.))
            .p_0()
            .accessibility_label(format!("{name} highlight"))
            .tooltip(name)
            .toggled(on)
            .disabled(locked)
            .child(
                div()
                    .size(super::text_size::pt(20.))
                    .rounded_full()
                    .bg(rgb(hex))
                    .border_2()
                    .border_color(if on { theme.foreground } else { gpui_kit::transparent_black() }),
            )
            .on_click(move |_, window, cx| {
                // Glass's own blue is no setting at all.
                let value = if i == 0 { String::new() } else { format!("#{code}") };
                act(window, cx, move || actions::set_setting("accent", &value))
            })
    }))
}

/// Tailscale, optional: what it's doing for Glass, and the one thing to do next if anything.
fn tailscale_row(tailnet: &Tailnet, on_tailnet: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (detail, control): (String, AnyElement) = match tailnet {
        Tailnet::Checking => ("Checking…".into(), div().into_any_element()),
        Tailnet::Ready(name) if on_tailnet => (format!("Your devices signed in to it reach this computer at {name}."), ui::status("On", theme.success).into_any_element()),
        Tailnet::Ready(_) => (
            "It's running here. Use it for Glass, and devices signed in to it connect without a link.".into(),
            Button::new("use-ts")
                .small()
                .label("Use Tailscale")
                .on_click(|_, window, cx| {
                    let rt = Store::runtime(cx);
                    act(window, cx, move || {
                        rt.block_on(crate::tailscale::ensure_cert(&crate::config_dir().join("certs")))
                            .ok_or_else(|| anyhow::anyhow!("Couldn't get a certificate from Tailscale. Check HTTPS is on in its DNS settings, then try again."))?;
                        actions::restart()
                    })
                })
                .into_any_element(),
        ),
        Tailnet::Missing => (
            "Optional. A free private network for your own devices. Glass works without it: links reach any network.".into(),
            Button::new("get-ts").small().ghost().label("Learn more").icon(I::ExternalLink).on_click(|_, _, _| actions::open(actions::TAILSCALE_DOWNLOAD)).into_any_element(),
        ),
        Tailnet::NotRunning | Tailnet::LoggedOut => (
            "Installed, but not signed in.".into(),
            Button::new("open-ts").small().label("Open Tailscale").on_click(|_, _, _| actions::open_tailscale()).into_any_element(),
        ),
        Tailnet::NoHttps(_) => (
            "Glass needs HTTPS certificates turned on, at the bottom of Tailscale's DNS page.".into(),
            Button::new("ts-https").small().label("Open DNS settings").icon(I::ExternalLink).on_click(|_, _, _| actions::open("https://login.tailscale.com/admin/dns")).into_any_element(),
        ),
    };
    ui::row("Tailscale", detail, control, cx)
}

/// An example value for an empty field.
fn example(key: &str) -> String {
    match key {
        "relay" => "https://glass.example.com".into(),
        "forward-ports" => "3000, 8888".into(),
        "bind" => "tailscale, 127.0.0.1".into(),
        "name" => "Studio Mac".into(),
        "accent" => "#5cb2ff".into(),
        "recordings-dir" => "~/Movies/Glass".into(),
        "oidc-issuer" => "https://accounts.google.com".into(),
        "oidc-client-id" => "1234-abc.apps.googleusercontent.com".into(),
        "oidc-allow" => "you@example.com, @example.com".into(),
        "ldap-url" => "ldaps://ldap.example.com".into(),
        "ldap-user-dn" => "uid={user},ou=people,dc=…".into(),
        "ldap-base-dn" => "dc=example,dc=com".into(),
        "ldap-user-filter" => "(uid={user})".into(),
        "ldap-group-attr" => "memberOf".into(),
        "posture-tailnet-tags" => "tag:trusted".into(),
        "posture-os" => "macos, ios".into(),
        "posture-min-browser" => "120".into(),
        _ => help(key).to_string(),
    }
}

/// A native confirmation, then the action.
pub fn confirm(
    window: &mut Window,
    cx: &mut App,
    title: &str,
    detail: &str,
    ok: &str,
    f: impl FnOnce() -> anyhow::Result<String> + Send + 'static,
) {
    let answer = window.prompt(PromptLevel::Warning, title, Some(detail), &[ok, "Cancel"], cx);
    window
        .spawn(cx, async move |cx| {
            if answer.await == Ok(0) {
                let _ = cx.update(|window, cx| act(window, cx, f));
            }
        })
        .detach();
}
