use super::*;
use crate::tr;

#[derive(PartialEq, Clone, Copy)]
pub(super) enum VibControl {
    Toggle,
    Start,
    FadeIn,
    FadeOut,
    Depth,
    Period,
    Shift,
}
use VibControl::*;

struct Handles {
    toggle: Pos2,
    envelope: [Pos2; 4],
    period: Rect,
}
impl Handles {
    fn new(g: Grid, n: &Note) -> Self {
        let v = n.vibrato;
        let end = g.x(n.end() as f32);
        let width = g.w * n.duration as f32 * v.length / 100.;
        let x = end - width;
        let y = g.y(n.tone as f32 - 2.5);
        let depth = y - g.h * v.depth / 50.;
        let w = g.w * (g.after_ms(n.position as f32, v.period) - n.position as f32);
        Self {
            toggle: pos2(end - 6., y - 1.5 * g.h),
            envelope: [
                pos2(x, y),
                pos2(x + width * v.fade_in / 100., depth),
                pos2(end - width * v.fade_out / 100., depth),
                pos2(end, y),
            ],
            period: Rect::from_center_size(
                pos2(x + w * (0.5 + v.shift / 100.), y + g.h * 0.5),
                vec2(w, g.h / 3.),
            ),
        }
    }
    fn hit(&self, pos: Pos2, active: bool) -> Option<VibControl> {
        if self.toggle.distance(pos) <= 6. {
            return Some(Toggle);
        }
        if !active {
            return None;
        }
        for (handle, point) in [Start, FadeIn, FadeOut].into_iter().zip(self.envelope) {
            if pos.distance(point) <= 5. {
                return Some(handle);
            }
        }
        if (self.envelope[1].x..=self.envelope[2].x).contains(&pos.x)
            && (pos.y - self.envelope[1].y).abs() < 4.
        {
            return Some(Depth);
        }
        if self.period.expand(2.).contains(pos) {
            return Some(if pos.x >= self.period.right() - 5. {
                Period
            } else {
                Shift
            });
        }
        None
    }
}

pub(super) struct VibDrag {
    pub index: usize,
    pub control: VibControl,
    id: Uuid,
    origin: Pos2,
    initial: model::Vibrato,
}
impl VibDrag {
    pub fn hit(part: &VoicePart, g: Grid, pos: Pos2) -> Option<Self> {
        part.notes.iter().enumerate().rev().find_map(|(index, n)| {
            let control = Handles::new(g, n).hit(pos, n.vibrato.length > 0.)?;
            Some(Self {
                index,
                control,
                id: n.id,
                origin: pos,
                initial: n.vibrato,
            })
        })
    }
    pub fn cursor(&self) -> egui::CursorIcon {
        match self.control {
            Depth => egui::CursorIcon::ResizeVertical,
            Period => egui::CursorIcon::ResizeHorizontal,
            _ => egui::CursorIcon::PointingHand,
        }
    }
    pub fn update(&self, part: &mut VoicePart, g: Grid, pos: Pos2, p: &egui::Painter) {
        let Some(n) = part.notes.get_mut(self.index).filter(|n| n.id == self.id) else {
            return;
        };
        let end = n.end() as f32;
        let tick = g.tick(pos.x);
        let v = &mut n.vibrato;
        *v = self.initial;
        let length = (v.length * n.duration as f32 / 100.).max(0.001);
        let start = end - length;
        let text = match self.control {
            Toggle => return,
            Start => {
                v.length = ((end - tick) * 100. / n.duration.max(1) as f32).clamp(0., 100.);
                format!("{:.0}%", v.length)
            }
            FadeIn => {
                v.fade_in = ((tick - start) * 100. / length).clamp(0., 100.);
                v.fade_out = v.fade_out.min(100. - v.fade_in);
                format!("{:.0}%", v.fade_in)
            }
            FadeOut => {
                v.fade_out = ((end - tick) * 100. / length).clamp(0., 100.);
                v.fade_in = v.fade_in.min(100. - v.fade_out);
                format!("{:.0}%", v.fade_out)
            }
            Depth => {
                v.depth = ((g.tone(pos.y) - n.tone as f32 + 2.5) * 50.).clamp(5., 200.);
                tr!(
                    "vibrato.depth_tip",
                    "{value} ct",
                    value = format!("{:.1}", v.depth)
                )
            }
            Period => {
                v.period =
                    ((g.ms(tick) - g.ms(start)) as f32 / (1. + v.shift / 100.)).clamp(5., 500.);
                tr!(
                    "vibrato.period_tip",
                    "{value} ms",
                    value = format!("{:.1}", v.period)
                )
            }
            Shift => {
                v.shift = (v.shift
                    + (g.ms(tick) - g.ms(g.tick(self.origin.x))) as f32 * 100. / v.period.max(5.))
                .clamp(0., 100.);
                format!("{:.0}%", v.shift)
            }
        };
        value_tip(p, pos, &text);
    }
}

pub(super) fn paint(p: &egui::Painter, g: Grid, n: &Note) {
    let h = Handles::new(g, n);
    let active = n.vibrato.length > 0.;
    let color = if active {
        accent_hover()
    } else {
        Color32::from_gray(170)
    };
    let points = (0..=12)
        .map(|i| {
            h.toggle
                + vec2(
                    i as f32 - 6.,
                    (i as f32 * std::f32::consts::TAU / 12.).sin() * 3.,
                )
        })
        .collect();
    p.add(egui::Shape::line(
        points,
        Stroke::new(if active { 2. } else { 1. }, color),
    ));
    if active {
        let pen = Stroke::new(1., Color32::LIGHT_GRAY);
        p.add(egui::Shape::line(h.envelope.to_vec(), pen));
        for &point in &h.envelope[..3] {
            p.circle_filled(point, 3., pen.color);
        }
        p.rect_stroke(h.period, 1., pen, egui::StrokeKind::Inside);
        p.vline(h.period.right() - 2., h.period.y_range(), pen);
    }
}
