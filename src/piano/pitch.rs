use super::*;
use crate::tr;

#[derive(Clone, Copy)]
pub(super) struct PitchShape {
    pub tool: PianoTool,
    period: f32,
    amplitude: f32,
    strength: f32,
}
impl PitchShape {
    pub fn new(tool: PianoTool) -> Self {
        Self {
            tool,
            period: 120.,
            amplitude: 100.,
            strength: 2.,
        }
    }
    pub fn sample(self, a: (i32, f32), b: (i32, f32), x: f32) -> f32 {
        if a.0 == b.0 {
            return b.1;
        }
        let (a, b) = if a.0 > b.0 { (b, a) } else { (a, b) };
        let span = (b.0 - a.0) as f32;
        let dx = (x - a.0 as f32).clamp(0., span);
        let t = dx / span;
        let center = a.1 + (b.1 - a.1) * t;
        match self.tool {
            PitchSCurve => {
                let l = t.powf(self.strength);
                a.1 + (b.1 - a.1) * l / (l + (1. - t).powf(self.strength))
            }
            PitchSineWave => {
                let period = self.period.trunc().clamp(5., span.max(5.));
                let fade = (span * 0.1).clamp(5., period);
                center
                    + (std::f32::consts::TAU * dx / period).sin()
                        * self.amplitude
                        * (dx.min(span - dx) / fade).min(1.)
            }
            _ => center,
        }
    }
}

pub(super) struct Preview {
    shape: PitchShape,
    from: (i32, f32),
    to: (i32, f32),
    adjusting: Option<Pos2>,
}
impl FreeloidApp {
    pub(super) fn pitch_preview(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        p: &egui::Painter,
        g: Grid,
        origin: Option<Pos2>,
    ) -> bool {
        let tool = self.piano_tool;
        if self.editor.consume_preview_click {
            self.editor.consume_preview_click = ui.input(|i| i.pointer.any_down());
            return true;
        }
        let (pointer, pressed, cancel) = ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.button_pressed(Primary),
                i.pointer.button_pressed(Secondary)
                    || i.key_pressed(egui::Key::Escape)
                    || !i.focused,
            )
        });
        if self
            .editor
            .preview
            .as_ref()
            .is_some_and(|v| v.shape.tool != tool || cancel)
        {
            self.editor.preview = None;
            self.editor.consume_preview_click = ui.input(|i| i.pointer.any_down());
            return true;
        }
        if !matches!(tool, PitchSCurve | PitchSineWave | PitchLine) || self.part().is_none() {
            return false;
        }
        if self.editor.preview.is_none() {
            if resp.drag_started_by(Primary)
                && let Some(start) = origin
            {
                self.editor.preview = Some(Preview {
                    shape: PitchShape::new(tool),
                    from: g.pitch(start),
                    to: g.pitch(start),
                    adjusting: None,
                });
            } else {
                return resp.clicked_by(Primary) && tool != PitchLine;
            }
        }
        let Some(pos) = pointer else {
            return true;
        };
        let mut v = self.editor.preview.take().unwrap();
        let apply = if let Some(prev) = v.adjusting {
            let delta = pos - prev;
            v.adjusting = Some(pos);
            if tool == PitchSineWave {
                v.shape.period =
                    (v.shape.period + delta.x).clamp(5., (v.from.0 - v.to.0).abs().max(5) as f32);
                v.shape.amplitude = (v.shape.amplitude - 2. * delta.y).clamp(0., 1200.);
            } else {
                v.shape.strength = (v.shape.strength - 0.05 * delta.y).clamp(1., 8.);
            }
            if pressed && !g.rect.contains(pos) {
                return true;
            }
            pressed || ui.input(|i| i.key_pressed(egui::Key::Enter))
        } else {
            v.to = g.pitch(pos);
            if resp.drag_stopped_by(Primary) {
                if tool != PitchLine {
                    let start = pos2(g.x(v.from.0 as f32), g.y(v.from.1 / 100.));
                    if start.distance(pos) <= 5. {
                        return true;
                    }
                    v.adjusting = Some(pos);
                }
                tool == PitchLine
            } else {
                false
            }
        };
        if apply {
            self.editor.consume_preview_click = pressed && ui.input(|i| i.pointer.any_down());
            let overwrite = self.pitch_overwrite;
            draw_pitch(
                self.part_mut().unwrap(),
                v.shape,
                v.from,
                v.to,
                g.axis,
                false,
                overwrite,
            );
            ui.ctx().request_repaint();
            return true;
        }
        let a = g.x(v.from.0.min(v.to.0) as f32).max(g.rect.left());
        let b = g.x(v.from.0.max(v.to.0) as f32).min(g.rect.right());
        let points = (0..=(b - a).ceil() as i32)
            .map(|i| {
                let x = a + i as f32;
                pos2(x, g.y(v.shape.sample(v.from, v.to, g.tick(x)) / 100.))
            })
            .collect();
        p.add(egui::Shape::line(
            points,
            Stroke::new(2., Color32::from_rgb(255, 203, 126)),
        ));
        let label = match tool {
            PitchSineWave => tr!(
                "pitch.sine_tip",
                "λ {period} ticks   {amplitude} ct",
                period = format!("{:.0}", v.shape.period),
                amplitude = format!("{:.0}", v.shape.amplitude)
            ),
            PitchSCurve => tr!(
                "pitch.scurve_tip",
                "S {strength}",
                strength = format!("{:.2}", v.shape.strength)
            ),
            _ => tr!("pitch.line", "Line"),
        };
        value_tip(p, pos, &label);
        self.editor.preview = Some(v);
        true
    }
}
