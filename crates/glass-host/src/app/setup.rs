//! First run, the window's version of `glass setup`. It opens on one question: get help from
//! someone right now (nothing installed), or set this computer up to use from your other
//! devices. Setting up is then automatic: Glass turns itself on, asks macOS for its two
//! permissions, and shows a QR code for your iPad. Tailscale isn't a step: when it's there,
//! Glass uses it; when it isn't, the QR code is a link that works from any network.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::data::Tailnet;
use super::ui::{self, I};
use super::{GlassApp, Store, actions};
use crate::permissions;

/// Screen Recording often applies only to a fresh process: restart this often while
/// waiting, at most a few times (each launch can show the system prompt again).
const NUDGE_EVERY: Duration = Duration::from_secs(8);
const MAX_NUDGES: u32 = 3;
/// A device let in by setup's link keeps access a week: it's the owner's own iPad.
pub(super) const SETUP_GRANT: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    Welcome,
    Service,
    Permissions,
    Connect,
}

/// The steps after Welcome. Only a Mac asks for permissions.
fn steps() -> &'static [Step] {
    if cfg!(target_os = "macos") { &[Step::Service, Step::Permissions, Step::Connect] } else { &[Step::Service, Step::Connect] }
}

#[derive(Clone)]
pub struct Setup {
    pub step: Step,
    busy: bool,
    /// Why the step's last try failed, shown with Try again.
    failed: Option<String>,
    /// Asked for Screen Recording: restart the service until it applies.
    nudging: bool,
    link: Option<(String, String)>,
    /// The step's latest background task, for telling when an older one finishes.
    task: u64,
}

impl Default for Setup {
    fn default() -> Self {
        Self { step: Step::Welcome, busy: false, failed: None, nudging: false, link: None, task: 0 }
    }
}

impl Setup {
    /// Setup at a step by name (for screenshots and tests).
    pub fn at(name: &str) -> Self {
        let step = match name {
            "service" => Step::Service,
            "permissions" => Step::Permissions,
            "connect" => Step::Connect,
            _ => Step::Welcome,
        };
        Self { step, ..Self::default() }
    }

    /// A background task from `step`, numbered `task`, is still what setup is waiting for: the
    /// person hasn't moved on (Skip) or started another.
    fn current(&self, step: Step, task: u64) -> bool {
        self.step == step && self.task == task
    }
}

/// Whether setup takes the window now: first run (never set up), once the first read is in,
/// and not dismissed, on disk or just now if that couldn't be written.
pub fn should_open(loaded: bool, open: bool, installed: bool, dismissed_on_disk: bool, dismissed_here: bool) -> bool {
    loaded && !open && !installed && !dismissed_on_disk && !dismissed_here
}

/// The step after `step`: permissions are skipped when there's nothing to allow.
fn after(step: Step, allowed: bool) -> Step {
    let next = steps().iter().skip_while(|s| **s != step).nth(1).copied().unwrap_or(Step::Connect);
    if next == Step::Permissions && allowed { Step::Connect } else { next }
}

fn marker() -> std::path::PathBuf {
    crate::config_dir().join("app-setup-done")
}

/// Setup was finished or skipped once; don't offer it again on launch.
pub fn dismissed() -> bool {
    marker().exists()
}

impl GlassApp {
    fn setup_mut(&mut self) -> Option<&mut Setup> {
        self.setup.as_mut()
    }

    pub(super) fn step_to(&mut self, step: Step, cx: &mut Context<Self>) {
        if let Some(s) = self.setup_mut() {
            s.step = step;
            s.busy = false;
            s.failed = None;
        }
        if step == Step::Connect {
            self.setup_link(cx);
        }
        cx.notify();
    }

    /// On to the step after this one.
    fn step_on(&mut self, cx: &mut Context<Self>) {
        let Some(step) = self.setup.as_ref().map(|s| s.step) else { return };
        let allowed = self.store.read(cx).snap.permissions() == (true, true);
        self.step_to(after(step, allowed), cx);
    }

    /// Permissions came through while setup was asking for them: move on by itself.
    pub(super) fn setup_on_store(&mut self, cx: &mut Context<Self>) {
        let allowed = self.store.read(cx).snap.permissions() == (true, true);
        if allowed && self.setup.as_ref().is_some_and(|s| s.step == Step::Permissions) {
            self.step_to(Step::Connect, cx);
        }
    }

    fn finish_setup(&mut self, cx: &mut Context<Self>) {
        let _ = std::fs::create_dir_all(crate::config_dir());
        if let Err(e) = std::fs::write(marker(), b"") {
            tracing::warn!("setup: can't save that it's done: {e}");
        }
        self.setup_dismissed = true;
        self.setup = None;
        cx.notify();
    }

    /// Runs `f` off the main thread with the step's button spinning; `then` gets the result.
    /// A failure is shown in the step, with Try again.
    fn setup_task<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let Some((step, task)) = self.setup_mut().map(|s| {
            s.busy = true;
            s.failed = None;
            s.task += 1;
            (s.step, s.task)
        }) else {
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async move { f() }).await;
            let _ = this.update(cx, |this, cx| {
                // Moved on while it ran: its result doesn't move setup anywhere.
                if this.setup.as_ref().is_some_and(|s| s.current(step, task)) {
                    if let Some(s) = this.setup_mut() {
                        s.busy = false;
                    }
                    match r {
                        Ok(v) => then(this, v, cx),
                        Err(e) => {
                            if let Some(s) = this.setup_mut() {
                                s.failed = Some(format!("{e:#}"));
                            }
                        }
                    }
                }
                Store::refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// "Set up this computer": turns Glass on (starting at login), with HTTPS from Tailscale
    /// when it's ready, then on to the next step. Nothing to click on the way.
    fn begin_install(&mut self, cx: &mut Context<Self>) {
        self.step_to(Step::Service, cx);
        if self.store.read(cx).snap.running() {
            self.step_on(cx);
            return;
        }
        let rt = Store::runtime(cx);
        let tailscale = matches!(self.store.read(cx).tailnet, Tailnet::Ready(_));
        self.setup_task(
            cx,
            move || {
                crate::settings::first_setup_defaults();
                // Best effort: without it, setup's QR code is a link instead.
                if tailscale {
                    let _ = rt.block_on(crate::tailscale::ensure_cert(&crate::config_dir().join("certs")));
                }
                actions::install(true)
            },
            |this, _, cx| this.step_on(cx),
        );
    }

    /// The Connect step's link, made as it opens, when Tailscale doesn't give an address.
    fn setup_link(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let tailnet_url = store.tailnet.name().and(store.snap.url()).filter(|u| u.starts_with("https://"));
        if tailnet_url.is_some() || self.setup.as_ref().is_some_and(|s| s.link.is_some()) {
            return;
        }
        self.setup_task(
            cx,
            || actions::link(SETUP_GRANT, true, crate::access::Scope::default()),
            |this, made, cx| {
                if let Some(s) = this.setup_mut() {
                    s.link = Some(made);
                }
                cx.notify();
            },
        );
    }

    /// After "Allow…" for Screen Recording: restart the service a few times until the
    /// grant takes.
    fn nudge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.setup.as_ref().is_some_and(|s| s.nudging) {
            return;
        }
        if let Some(s) = self.setup_mut() {
            s.nudging = true;
        }
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..MAX_NUDGES {
                cx.background_executor().timer(NUDGE_EVERY).await;
                // Setup over (the person may be connecting by now): no more restarts.
                let Ok(done) = this.update(cx, |this, cx| this.setup.is_none() || this.store.read(cx).snap.permissions().0) else { return };
                if done {
                    break;
                }
                let _ = cx.background_executor().spawn(async { crate::agent::restart() }).await;
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(s) = this.setup_mut() {
                    s.nudging = false;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_setup(&mut self, setup: Setup, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let index = steps().iter().position(|s| *s == setup.step);
        let body = match setup.step {
            Step::Welcome => self.welcome(cx).into_any_element(),
            Step::Service => self.service_step(&setup, cx).into_any_element(),
            Step::Permissions => self.permissions_step(&setup, window, cx).into_any_element(),
            Step::Connect => self.connect_step(&setup, cx).into_any_element(),
        };
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(TitleBar::new().bg(theme.background).border_b_0())
            .child(
                div().id("setup").flex_1().min_h_0().overflow_y_scroll().child(
                    v_flex()
                        .w_full()
                        .items_center()
                        .px_8()
                        .pt_6()
                        .pb_10()
                        .child(
                            v_flex()
                                .w_full()
                                .max_w(super::text_size::pt(560.))
                                .gap_6()
                                // Progress: one bar per step.
                                .when_some(index, |d, index| {
                                    d.child(h_flex().gap_1p5().children(steps().iter().enumerate().map(|(i, _)| {
                                        div().h(px(3.)).flex_1().rounded_full().bg(if i <= index { theme.primary } else { theme.border })
                                    })))
                                })
                                .child(body),
                        ),
                ),
            )
    }

    fn welcome(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let choice = |id: &'static str, icon: I, title: &'static str, line: &'static str| {
            h_flex()
                .id(id)
                .w_full()
                .p_5()
                .gap_4()
                .rounded(px(16.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary)
                .text_left()
                .cursor_pointer()
                .hover(|d| d.border_color(theme.primary).bg(theme.secondary_hover))
                .child(
                    div()
                        .size(super::text_size::pt(44.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(12.))
                        .bg(theme.primary.opacity(0.14))
                        .child(Icon::new(icon).large().text_color(theme.primary)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(div().text_sm().text_color(theme.muted_foreground).child(line)),
                )
                .child(Icon::new(I::ChevronRight).small().text_color(theme.muted_foreground))
        };
        let help = choice(
            "choose-help",
            I::Hand,
            "Get help from someone",
            "Someone you trust sees this screen and helps you. Nothing is installed, and it ends when you close it.",
        )
        .on_click(cx.listener(|_, _, window, cx| match actions::get_help() {
                Ok(_) => cx.quit(),
                Err(e) => super::toast(window, cx, Err(e)),
            }));
        let install = choice(
            "choose-install",
            I::MonitorSmartphone,
            "Use this computer from my other devices",
            "Glass sets itself up. Then open this computer from your iPad, phone or any browser.",
        )
        .on_click(cx.listener(|this, _, _, cx| this.begin_install(cx)));
        v_flex()
            .items_center()
            .text_center()
            .gap_6()
            .pt(px(28.))
            .child(ui::logo(88.))
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_3xl().font_weight(FontWeight::BOLD).child("Welcome to Glass"))
                    .child(div().text_base().text_color(theme.muted_foreground).child("What would you like to do?")),
            )
            .child(v_flex().w_full().gap_3().child(install).child(help))
            .child(
                Button::new("skip-setup")
                    .ghost()
                    .label("Not now")
                    .on_click(cx.listener(|this, _, _, cx| this.finish_setup(cx))),
            )
    }

    fn step_header(&self, title: &str, line: &str, cx: &App) -> impl IntoElement {
        let step = self.setup.as_ref().map_or(Step::Welcome, |s| s.step);
        let n = steps().iter().position(|s| *s == step).map_or(1, |i| i + 1);
        v_flex()
            .gap_1()
            .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(cx.theme().primary).child(format!("STEP {n} OF {}", steps().len())))
            .child(div().text_2xl().font_weight(FontWeight::SEMIBOLD).child(title.to_string()))
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(line.to_string()))
    }

    /// What went wrong, and a button to try again.
    fn failure(&self, why: &str, retry: impl Fn(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        ui::group(
            vec![ui::icon_row(
                I::CircleAlert,
                theme.danger,
                "That didn't work",
                why.to_string(),
                Button::new("retry").small().primary().label("Try again").on_click(cx.listener(move |this, _, _, cx| retry(this, cx))),
                cx,
            )],
            cx,
        )
        .into_any_element()
    }

    fn service_step(&mut self, setup: &Setup, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let running = self.store.read(cx).snap.running();
        v_flex()
            .gap_5()
            .child(self.step_header(
                "Turning on Glass",
                &format!("It runs quietly in the background and starts when you log in. Its icon is in the {}.", super::ICON_PLACE),
                cx,
            ))
            .child(match &setup.failed {
                Some(why) => self.failure(why, |this, cx| this.begin_install(cx), cx),
                None => ui::group(
                    vec![ui::icon_row(
                        if running { I::CircleCheck } else { I::LoaderCircle },
                        if running { theme.success } else { theme.primary },
                        if running { "Glass is on" } else { "Setting up…" },
                        if running { "" } else { "This takes a few seconds." },
                        div(),
                        cx,
                    )],
                    cx,
                )
                .into_any_element(),
            })
            .when(running && !setup.busy, |d| {
                d.child(h_flex().justify_end().child(Button::new("svc-next").primary().label("Continue").on_click(cx.listener(|this, _, _, cx| this.step_on(cx)))))
            })
    }

    fn permissions_step(&mut self, setup: &Setup, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let snap = self.store.read(cx).snap.clone();
        let (screen, input) = snap.permissions();
        let state = |ok: bool, waiting: bool| -> AnyElement {
            if ok {
                ui::status("Allowed", theme.success).into_any_element()
            } else if waiting {
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(I::LoaderCircle).xsmall())
                    .child("Waiting…")
                    .into_any_element()
            } else {
                div().into_any_element()
            }
        };
        v_flex()
            .gap_5()
            .child(self.step_header(
                "Let Glass see and use this screen",
                "Your Mac asks you to say yes twice. Click Allow, then switch on Glass in the list that opens. This page moves on by itself.",
                cx,
            ))
            .child(ui::group(
                vec![
                    ui::icon_row(
                        I::Monitor,
                        if screen { theme.success } else { theme.primary },
                        "Show this screen",
                        "Screen Recording. If your Mac offers to quit and reopen Glass, say yes.",
                        h_flex().gap_2().child(state(screen, setup.nudging)).when(!screen, |d| {
                            d.child(Button::new("allow-screen").small().primary().label("Allow…").on_click(cx.listener(|this, _, window, cx| {
                                permissions::open_pane(permissions::SCREEN_RECORDING_PANE);
                                this.nudge(window, cx);
                            })))
                        }),
                        cx,
                    ),
                    ui::icon_row(
                        I::MousePointerClick,
                        if input { theme.success } else { theme.primary },
                        "Use the mouse and keyboard",
                        "Accessibility.",
                        h_flex().gap_2().child(state(input, false)).when(!input, |d| {
                            d.child(Button::new("allow-input").small().primary().label("Allow…").on_click(|_, _, _| {
                                permissions::open_pane(permissions::ACCESSIBILITY_PANE)
                            }))
                        }),
                        cx,
                    ),
                ],
                cx,
            ))
            .when(!screen, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Glass isn't in the list? Click + below it and choose glass in your home folder's .glass/bin."),
                )
            })
            .child(
                h_flex()
                    .justify_between()
                    .child(Button::new("perm-skip").ghost().label("Skip for now").on_click(cx.listener(|this, _, _, cx| this.step_to(Step::Connect, cx))))
                    .child(
                        Button::new("perm-next")
                            .primary()
                            .label("Continue")
                            .disabled(!(screen && input))
                            .on_click(cx.listener(|this, _, _, cx| this.step_to(Step::Connect, cx))),
                    ),
            )
    }

    fn connect_step(&mut self, setup: &Setup, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let store = self.store.read(cx);
        let tailnet_url = store.tailnet.name().and(store.snap.url()).filter(|u| u.starts_with("https://"));
        let lan = store.snap.lan.clone();
        let link = setup.link.clone();
        let shown = tailnet_url.clone().or_else(|| link.as_ref().map(|(u, _)| u.clone()));
        let body = match (&shown, &setup.failed) {
            (Some(url), _) => {
                let copy = url.clone();
                h_flex()
                    .p_5()
                    .gap_5()
                    .rounded(px(16.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(ui::qr(url, 168.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_3()
                            .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child("Point your iPad's camera here"))
                            .child(div().text_sm().text_color(theme.muted_foreground).child(if tailnet_url.is_some() {
                                "Or open this address on any device signed in to your Tailscale."
                            } else {
                                "Or send it the link. It works once, on one device, from any network, and keeps that device connected for a week."
                            }))
                            .child(ui::mono(url.clone()).p_2().rounded(px(7.)).bg(theme.background).border_1().border_color(theme.border).truncate())
                            .child(h_flex().child(Button::new("copy-setup-url").small().icon(I::Copy).label("Copy").on_click(move |_, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                                super::toast(window, cx, Ok("Copied.".into()));
                            }))),
                    )
                    .into_any_element()
            }
            (None, Some(why)) => self.failure(why, |this, cx| this.setup_link(cx), cx),
            (None, None) => ui::group(vec![ui::icon_row(I::LoaderCircle, theme.primary, "Making a link for your iPad…", "", div(), cx)], cx).into_any_element(),
        };
        v_flex()
            .gap_5()
            .child(self.step_header(
                "Connect your iPad or phone",
                "Glass opens in its browser. Nothing to install there.",
                cx,
            ))
            .child(body)
            .child(div().text_xs().text_color(theme.muted_foreground).child(match &lan {
                Some(addr) => format!(
                    "Another computer on this network? Install Glass there and this one shows up under Machines (or type {addr}). Tip: in Safari, Share › Add to Home Screen opens Glass full screen."
                ),
                None => "Tip: in Safari, Share › Add to Home Screen opens Glass full screen.".into(),
            }))
            .child(
                h_flex().justify_end().child(
                    Button::new("finish")
                        .primary()
                        .label("Done")
                        .icon(I::Check)
                        .on_click(cx.listener(|this, _, _, cx| this.finish_setup(cx))),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Setup, Step, after, should_open};

    #[test]
    fn a_slow_task_doesnt_move_setup_once_the_person_has() {
        let mut s = Setup { step: Step::Service, task: 1, ..Setup::default() };
        assert!(s.current(Step::Service, 1));
        // Skip: on to the next step, while the service is still starting.
        s.step = Step::Permissions;
        assert!(!s.current(Step::Service, 1));
        // A second task at the same step: the first one's result is out of date too.
        s.task = 2;
        assert!(!s.current(Step::Permissions, 1));
        assert!(s.current(Step::Permissions, 2));
    }

    #[test]
    fn setup_stays_dismissed_even_if_that_couldnt_be_saved() {
        assert!(should_open(true, false, false, false, false));
        assert!(!should_open(false, false, false, false, false), "not read yet");
        assert!(!should_open(true, true, false, false, false), "already open");
        assert!(!should_open(true, false, true, false, false), "installed");
        assert!(!should_open(true, false, false, true, false), "dismissed");
        assert!(!should_open(true, false, false, false, true), "dismissed, but the file couldn't be written");
    }

    #[test]
    fn permissions_already_allowed_are_skipped() {
        assert_eq!(after(Step::Service, true), Step::Connect);
        assert_eq!(after(Step::Permissions, false), Step::Connect);
        if cfg!(target_os = "macos") {
            assert_eq!(after(Step::Service, false), Step::Permissions);
        } else {
            assert_eq!(after(Step::Service, false), Step::Connect);
        }
    }
}
