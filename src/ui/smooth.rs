//! Smooth wheel scrolling for the long pages.
//!
//! egui smooths wheel steps assuming 60 fps frames whenever a frame was triggered by input,
//! so on a 180 Hz monitor the distance moved per frame jumps around. Here each scroll area
//! keeps a target offset and glides to it by the real time between frames, like native
//! smooth scrolling.

use egui::{Event, MouseWheelUnit, Rect, Ui};

/// Points per wheel line (one notch is one line on Windows).
const LINE: f32 = 60.0;
/// Time constant of the glide: about 90 % of the way in 0.13 s.
const TAU: f32 = 0.055;

#[derive(Clone, Copy)]
struct State {
    current: f32,
    target: f32,
    max: f32,
    rect: Rect,
    last: f64,
    /// Where the page was before its content shrank, and until when it goes back there.
    back: Option<(f32, f64)>,
}

/// Content that is being read again may be gone for a moment.
const BACK_SECS: f64 = 1.5;

impl Default for State {
    fn default() -> Self {
        State { current: 0.0, target: 0.0, max: 0.0, rect: Rect::NOTHING, last: 0.0, back: None }
    }
}

/// A vertical scroll area with smooth wheel scrolling (scroll bar dragging works as usual).
pub fn vertical<R>(ui: &mut Ui, id: &str, shrink: bool, add: impl FnOnce(&mut Ui) -> R) -> R {
    let key = egui::Id::unique(("smooth-scroll", id));
    let mut st: State = ui.data(|d| d.get_temp(key)).unwrap_or_default();
    let (hover, delta, now) = ui.input(|i| {
        let hover = i.pointer.hover_pos().is_some_and(|p| st.rect.contains(p));
        let mut d = 0.0;
        for e in &i.events {
            if let Event::MouseWheel { unit, delta, modifiers, .. } = e {
                if modifiers.ctrl || modifiers.command {
                    continue;
                }
                d += match unit {
                    MouseWheelUnit::Line => delta.y * LINE,
                    MouseWheelUnit::Point => delta.y,
                    MouseWheelUnit::Page => delta.y * st.rect.height(),
                };
            }
        }
        (hover, d, i.time)
    });
    if hover && delta != 0.0 {
        st.target = (st.target - delta).clamp(0.0, st.max);
        st.back = None;
    }
    // Real time since this area last drew, capped so the first frame after idling does not jump.
    let dt = ((now - st.last) as f32).clamp(0.0, 1.0 / 90.0);
    st.last = now;
    st.current += (st.target - st.current) * (1.0 - (-dt / TAU).exp());
    if (st.target - st.current).abs() < 0.5 {
        st.current = st.target;
    } else {
        ui.ctx().request_repaint();
    }
    let out = egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink(shrink)
        .scroll_source(egui::containers::scroll_area::ScrollSource { mouse_wheel: false, ..Default::default() })
        .vertical_scroll_offset(st.current)
        .show(ui, |ui| {
            // Room for the scroll bar, so cards keep their right edge.
            ui.set_max_width(ui.available_width() - 14.0);
            add(ui)
        });
    let offset = out.state.clamped_offset().y;
    let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
    if max < st.current - 1.0 && st.back.is_none() {
        st.back = Some((st.current, now + BACK_SECS));
    }
    // Scroll bar dragged, content shrank, or a scroll_to: follow it.
    if (offset - st.current).abs() > 1.0 {
        st.current = offset;
        st.target = offset;
    }
    st.max = max;
    st.target = st.target.min(st.max);
    if let Some((y, until)) = st.back {
        if now > until {
            st.back = None;
        } else if y <= max {
            (st.current, st.target, st.back) = (y, y, None);
            ui.ctx().request_repaint();
        }
    }
    st.rect = out.inner_rect;
    ui.data_mut(|d| d.insert_temp(key, st));
    out.inner
}
