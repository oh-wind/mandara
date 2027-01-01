//! A pointer-only workspace menu on the existing shell surface.
use super::*;
use crate::hub::hub;
use mandara_compositor::CompositorKind;
use mandara_config::surfaces::PanelAnimation;

pub(super) struct Peek {
    titles: std::collections::HashMap<u64, String>,
    hovered: Option<u32>,
    open: Option<u32>,
    anchor: f32,
    bounds: Option<Bounds<Pixels>>,
    task: Option<Task<()>>,
    reveal: SpringValue<f32>,
    custom: bool,
}

impl Peek {
    pub(super) fn new() -> Self {
        Self {
            titles: Default::default(),
            hovered: None,
            open: None,
            anchor: 0.,
            bounds: None,
            task: None,
            reveal: SpringValue::new(0., PANEL_SPRING),
            custom: false,
        }
    }
    pub(super) fn shown(&self) -> bool {
        self.open.is_some()
    }
    pub(super) fn step(&mut self, dt: f32, speed: f32) -> bool {
        let _scope =
            mandara_core::spring::MotionScope::new(mandara_config::motion::surface_speed(speed));
        step_spring(&mut self.reveal, self.custom, dt)
    }
    fn hide(&mut self) {
        self.titles.clear();
        self.open = None;
        self.bounds = None;
        self.reveal.set_target(0.);
        self.reveal.snap_to_target();
    }
}

impl ShellView {
    pub(crate) fn workspace_hover(
        &mut self,
        id: u32,
        over: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let peek = &mut self.workspace_peek;
        if !over {
            if peek.hovered == Some(id) {
                peek.hovered = None;
            }
            return;
        }
        let cfg = self.config.read(cx).snapshot();
        if !cfg.bar().workspace_hover_list
            || cfg.bar().position != BarPosition::Top
            || !window.is_window_hovered()
        {
            return;
        }
        let h = hub(cx);
        let h = h.read(cx);
        if !h
            .compositor
            .as_ref()
            .is_some_and(|b| b.kind() == CompositorKind::Hyprland)
        {
            return;
        }
        peek.hovered = Some(id);
        if peek.open == Some(id) {
            return;
        }
        peek.hide();
        peek.task = None;
        let available = h
            .clients
            .iter()
            .filter(|c| {
                c.monitor == self.monitor && !c.on_special && !c.minimized && c.tags.contains(&id)
            })
            .take(2)
            .count()
            >= 2;
        let backend = h.compositor.clone().unwrap();
        cx.notify();
        if !available {
            return;
        }
        let leave = cfg.panels.leave_delay();
        peek.task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(260))
                .await;
            let opened = this.update_in(cx, |this, window, cx| {
                let peek = &mut this.workspace_peek;
                if !window.is_window_hovered() || peek.hovered != Some(id) {
                    return false;
                }
                peek.open = Some(id);
                peek.anchor = f32::from(window.mouse_position().x);
                let cfg = this.config.read(cx).get();
                let (spring, custom) = spring_for(PANEL_SPRING, &cfg.panels.spring);
                peek.reveal.set_config(spring);
                peek.custom = custom;
                peek.reveal
                    .set_instant(cfg.panels.animation == PanelAnimation::None);
                peek.reveal.set_target(1.);
                cx.notify();
                true
            });
            if !matches!(opened, Ok(true)) {
                return;
            }
            // Title-only events do not refresh Hyprland's entire client list.
            // Take one fresh snapshot per opening, never on the render thread.
            if let Ok(latest) = cx
                .background_executor()
                .spawn(async move { backend.get_all_clients() })
                .await
            {
                let _ = this.update(cx, |this, cx| {
                    if this.workspace_peek.open != Some(id) {
                        return;
                    }
                    this.workspace_peek.titles = latest
                        .into_iter()
                        .filter(|c| c.tags.contains(&id) && !c.on_special)
                        .map(|c| (c.id, c.title))
                        .collect();
                    cx.notify();
                });
            }
            // Wayland can leave the entire surface without sending another
            // mouse move. Recheck only while this menu is displayed.
            let mut away = None;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(48))
                    .await;
                let keep = this.update_in(cx, |this, window, cx| {
                    let peek = &mut this.workspace_peek;
                    if peek.open != Some(id) {
                        return false;
                    }
                    let inside = window.is_window_hovered()
                        && (peek.hovered == Some(id)
                            || peek
                                .bounds
                                .is_some_and(|bounds| bounds.contains(&window.mouse_position())));
                    if inside {
                        away = None;
                    } else if away.get_or_insert_with(Instant::now).elapsed() >= leave {
                        peek.hide();
                        cx.notify();
                        return false;
                    }
                    true
                });
                if !matches!(keep, Ok(true)) {
                    return;
                }
            }
        }));
    }

    pub(super) fn workspace_list(
        &mut self,
        cfg: &ShellConfig,
        palette: &MandaraPalette,
        busy: bool,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let peek = &mut self.workspace_peek;
        let id = peek.open?;
        let hub = hub(cx);
        let h = hub.read(cx);
        let clients: Vec<_> = h
            .clients
            .iter()
            .filter(|c| {
                c.monitor == self.monitor && !c.on_special && !c.minimized && c.tags.contains(&id)
            })
            .collect();
        if busy
            || self.autohide.is_hidden()
            || !cfg.bar().workspace_hover_list
            || self.metrics.position != BarPosition::Top
            || clients.len() < 2
        {
            peek.hide();
            return None;
        }
        let name = match h.navigation.get(&self.monitor) {
            Some(mandara_compositor::NavigationModel::Workspaces { workspaces }) => workspaces
                .iter()
                .find(|w| w.id == id)
                .map(|w| w.name.clone()),
            _ => None,
        }
        .unwrap_or_else(|| id.to_string());
        let header = mandara_i18n::tf(
            "Workspace {workspace} · {count} windows",
            &[("workspace", &name), ("count", &clients.len())],
        );
        let width = (344. * cfg.panels.width_scale()).min(self.surface.0 - 16.);
        let left = (peek.anchor - width / 2.).clamp(8., (self.surface.0 - width - 8.).max(8.));
        let top = self.metrics.bar_far_edge();
        let gap = cfg.panels.gap().clamp(3., 12.);
        let row = 40.0;
        let max_rows = (((self.surface.1 - top - gap) * cfg.panels.max_height() - 50.) / row)
            .floor()
            .clamp(1., 10.);
        let list_height = row * max_rows.min(clients.len() as f32);
        let height = list_height + 48.;
        let p = peek.reveal.value().clamp(0., 1.);
        let shown_height = if cfg.panels.animation == PanelAnimation::Morph {
            height * (0.36 + 0.64 * p)
        } else {
            height
        };
        let y = top + gap * p;
        let bounds = Bounds {
            origin: point(px(left), px(y)),
            size: size(px(width), px(shown_height)),
        };
        peek.bounds = Some(Bounds {
            origin: point(px(left), px(top - 3.)),
            size: size(px(width), px(shown_height + gap + 3.)),
        });
        let fg = palette.on_surface;
        let sub = palette.on_surface_variant;
        let hover = palette.primary.with_alpha(0.14).hsla();
        let focused = h.focused.as_ref().map(|f| f.id);
        let mut list = div()
            .id(("workspace-windows", id as usize))
            .h(px(list_height))
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .overflow_y_scroll();
        for c in clients {
            let addr = c.id;
            let active = focused == Some(addr);
            let title = h
                .focused
                .as_ref()
                .filter(|w| w.id == addr)
                .map(|w| &w.title)
                .or_else(|| peek.titles.get(&addr))
                .unwrap_or(&c.title);
            let label = if title.is_empty() {
                c.app_id.clone()
            } else {
                title.replace(['\r', '\n'], " ")
            };
            let icon = crate::plugins::workspaces::app_icon(&c.app_id, 21., fg, false, palette);
            let item = div()
                .id(("workspace-window", addr as usize))
                .flex_none()
                .w_full()
                .h(px(row))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .rounded(px(9.))
                .cursor_pointer()
                .when(active, |e| e.bg(palette.primary.with_alpha(0.09).hsla()))
                .hover(move |s| s.bg(hover))
                .child(icon)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .text_color(fg.hsla())
                        .child(label),
                )
                .when(active, |e| {
                    e.child(div().size(px(6.)).rounded_full().bg(palette.primary.hsla()))
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.workspace_peek.hide();
                    cx.notify();
                    if let Some(backend) = crate::hub::hub(cx).read(cx).compositor.clone() {
                        cx.background_executor()
                            .spawn(async move {
                                if let Err(e) = backend
                                    .dispatch_raw("focuswindow", &[&format!("address:0x{addr:x}")])
                                {
                                    tracing::warn!("workspace focus failed: {e}");
                                }
                            })
                            .detach();
                    }
                }));
            list = list.child(item);
        }
        let radius = crate::style::panel_radius(cfg.bar()).min(20.);
        let card = place(bounds)
            .id("workspace-menu")
            .occlude()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(radius))
            .p(px(8.))
            .opacity(p)
            .bg(palette.surface_container_high.hsla())
            .shadow(crate::plugins::panel_fx::elevation_scaled(
                palette,
                p,
                cfg.panels.shadow_strength,
            ))
            .child(
                div()
                    .h(px(32.))
                    .flex_none()
                    .w_full()
                    .flex()
                    .items_center()
                    .px(px(10.))
                    .text_color(sub.hsla())
                    .text_size(px(13.))
                    .child(header),
            )
            .child(list)
            .child(self.mask.region());
        let bridge = div()
            .absolute()
            .left(px((peek.anchor - 24.).max(0.)))
            .top(px(top - 6.))
            .w(px(48.))
            .h(px(gap + 7.))
            .child(self.mask.region());
        Some(
            div()
                .absolute()
                .inset_0()
                .child(bridge)
                .child(card)
                .into_any_element(),
        )
    }
}
