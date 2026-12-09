//! Invite: a one-time link for one person, with limits (how long, watch or use), shown as a
//! QR code; and who has access, to cut off. Links work from any network unless you keep them
//! to your Tailscale network. The rarer limits wait under More options.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable, ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::data;
use super::ui::{self, I};
use super::{GlassApp, act, actions};
use crate::access::Scope;

const GRANTS: [(&str, u64); 5] = [("30 min", 1800), ("1 hour", 3600), ("1 day", 86_400), ("1 week", 604_800), ("30 days", 2_592_000)];

pub struct LinkForm {
    grant: usize,
    control: bool,
    files: bool,
    clipboard: bool,
    ask: bool,
    passkey: bool,
    /// Only on your tailnet (when this computer is on one); otherwise from any network.
    tailnet_only: bool,
    /// More options are showing.
    more: bool,
    busy: bool,
    /// The last link made: (url, what it allows).
    made: Option<(String, String)>,
}

impl Default for LinkForm {
    fn default() -> Self {
        Self { grant: 2, control: true, files: true, clipboard: true, ask: false, passkey: false, tailnet_only: false, more: false, busy: false, made: None }
    }
}

impl GlassApp {
    pub(super) fn links(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = self.store.read(cx).snap.clone();
        let theme = cx.theme().clone();
        let f = &self.link;

        let grant = cx.listener(|this, i: &usize, _, cx| {
            this.link.grant = *i;
            cx.notify();
        });
        let labels: Vec<&'static str> = GRANTS.iter().map(|(l, _)| *l).collect();
        let chips = ui::segmented("grant", "For", &labels, f.grant, false, move |i, w, cx| grant(&i, w, cx), cx);

        let switch = |id: &'static str, name: &'static str, on: bool, set: fn(&mut LinkForm, bool), cx: &mut Context<Self>| {
            Switch::new(id).accessibility_label(name).checked(on).on_click(cx.listener(move |this, on: &bool, _, cx| {
                set(&mut this.link, *on);
                cx.notify();
            }))
        };
        // Watch or use: the one choice that matters most, as two segments.
        let control = cx.listener(|this, i: &usize, _, cx| {
            this.link.control = *i == 0;
            cx.notify();
        });
        let what = ui::segmented("what", "They can", &["Use it", "Only watch"], usize::from(!f.control), false, move |i, w, cx| control(&i, w, cx), cx);
        let on_tailnet = snap.url().is_some_and(|u| u.starts_with("https://"));
        let more = f.more;
        let mut form = vec![
            ui::row("They can", "Use: the mouse and keyboard too. Watch: see the screen only.", what, cx),
            ui::row("For", "From when they open the link.", chips, cx),
        ];
        if more {
            form.extend([
                ui::row("Files", "Send files here and download from here.", switch("l-files", "Files", f.files, |f, v| f.files = v, cx), cx),
                ui::row("Clipboard", "Copy and paste both ways.", switch("l-clip", "Clipboard", f.clipboard, |f, v| f.clipboard = v, cx), cx),
                ui::row("Ask me each time", format!("You allow each connection, here or from the {}.", super::ICON_PLACE), switch("l-ask", "Ask me each time", f.ask, |f, v| f.ask = v, cx), cx),
                ui::row("Require a passkey", "Face ID, Touch ID or a security key, on every connection.", switch("l-passkey", "Require a passkey", f.passkey, |f, v| f.passkey = v, cx), cx),
            ]);
            if on_tailnet {
                form.push(ui::row(
                    "Only on my Tailscale network",
                    "Off: it works from any network, end-to-end encrypted.",
                    switch("l-tailnet", "Only on my Tailscale network", f.tailnet_only, |f, v| f.tailnet_only = v, cx),
                    cx,
                ));
            }
        }
        form.push(
            h_flex()
                .px_4()
                .py_3()
                .justify_between()
                .child(
                    Button::new("more-options")
                        .ghost()
                        .small()
                        .icon(if more { I::ChevronDown } else { I::ChevronRight })
                        .label("More options")
                        .toggled(more)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.link.more = !this.link.more;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("make")
                        .primary()
                        .icon(I::Link)
                        .label("Create link")
                        .loading(f.busy)
                        .disabled(!snap.running() || !snap.policy.allows("links"))
                        .on_click(cx.listener(|this, _, window, cx| this.make_link(window, cx))),
                )
                .into_any_element(),
        );

        let made = f.made.clone().map(|(url, summary)| {
            let copy = url.clone();
            h_flex()
                .p_5()
                .gap_5()
                .rounded(px(16.))
                .border_1()
                .border_color(theme.primary.opacity(0.4))
                .bg(theme.primary.opacity(0.06))
                .child(ui::qr(&url, 148.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child("Send this link"))
                        .child(div().text_sm().text_color(theme.muted_foreground).child(summary))
                        .child(ui::mono(url).p_2().rounded(px(7.)).bg(theme.background).border_1().border_color(theme.border).truncate())
                        .child(
                            h_flex()
                                .gap_2()
                                .child(Button::new("copy-link").small().icon(I::Copy).label("Copy").on_click(move |_, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                                    super::toast(window, cx, Ok("Link copied.".into()));
                                }))
                                .child(Button::new("done-link").small().ghost().label("Done").on_click(cx.listener(|this, _, _, cx| {
                                    this.link.made = None;
                                    cx.notify();
                                }))),
                        ),
                )
        });

        let mut devices: Vec<AnyElement> = snap
            .passes
            .iter()
            .map(|p| {
                let id = p.id.clone();
                ui::icon_row(
                    if p.passkey { I::KeyRound } else { I::MonitorSmartphone },
                    theme.primary,
                    p.device.clone(),
                    format!("{} · {}", capitalize(&p.scope), data::until(p.expires)),
                    Button::new(SharedString::from(format!("revoke-{id}"))).ghost().small().label("Revoke").accessibility_label(format!("Revoke {}", p.device)).on_click(move |_, window, cx| {
                        let id = id.clone();
                        act(window, cx, move || actions::revoke(Some(&id)))
                    }),
                    cx,
                )
            })
            .collect();
        let any = !devices.is_empty();
        if !any {
            devices.push(ui::note("Nobody has access through a link right now.", cx));
        }

        ui::page("Invite someone", "Send a link to one person. It works once, on one device, for as long as you choose.", cx)
            .children(made)
            .child(ui::section("New link", form, cx))
            .child(ui::section("Who has access", devices, cx).when(any, |d| {
                d.child(
                    h_flex().justify_end().child(Button::new("revoke-all").danger().small().label("Cut off everyone…").on_click(|_, window, cx| {
                        super::prefs::confirm(
                            window,
                            cx,
                            "Cut off everyone?",
                            "Every link stops working, and anyone using one is disconnected.",
                            "Cut off everyone",
                            || actions::revoke(None),
                        )
                    })),
                )
            }))
    }

    fn make_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let f = &self.link;
        let grant = Duration::from_secs(GRANTS[f.grant].1);
        let scope = Scope { view_only: !f.control, files: f.files, clipboard: f.clipboard, ask: f.ask, passkey: f.passkey, support: false, app: None };
        let on_tailnet = self.store.read(cx).snap.url().is_some_and(|u| u.starts_with("https://"));
        // A link to this computer's own address only works on its tailnet.
        let anywhere = !(on_tailnet && f.tailnet_only);
        self.link.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_executor().spawn(async move { actions::link(grant, anywhere, scope) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.link.busy = false;
                match result {
                    Ok(made) => this.link.made = Some(made),
                    Err(e) => super::toast(window, cx, Err(e)),
                }
                super::Store::refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}
